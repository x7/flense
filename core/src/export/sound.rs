use anyhow::{Result, anyhow, bail};
use swf::{AudioCompression, SoundFormat, Tag, TagCode};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_MP3, CodecParameters, DecoderOptions};
use symphonia::core::formats::Packet;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::default::codecs::MpaDecoder;
use symphonia::default::formats::MpaReader;

use crate::document::{Document, RawTag};

#[derive(Clone, Debug, Default)]
pub struct Pcm {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

const DECODER_DELAY: usize = 529;

pub struct Clip {
    pub format: SoundFormat,
    pub blocks: Vec<Vec<u8>>,
    pub delay: usize,
    pub samples: Option<usize>,
}

pub fn describe(f: &SoundFormat) -> String {
    let codec = match f.compression {
        AudioCompression::UncompressedUnknownEndian | AudioCompression::Uncompressed => "PCM",
        AudioCompression::Adpcm => "ADPCM",
        AudioCompression::Mp3 => "MP3",
        AudioCompression::Nellymoser16Khz | AudioCompression::Nellymoser8Khz | AudioCompression::Nellymoser => "Nellymoser",
        AudioCompression::Aac => "AAC",
        AudioCompression::Speex => "Speex",
        AudioCompression::G711ALawPCM => "A-law",
        AudioCompression::G711MuLawPCM => "mu-law",
    };
    let width = match f.is_stereo {
        true => "stereo",
        false => "mono",
    };

    format!("{codec}, {} Hz, {width}", f.sample_rate)
}

pub fn clip(doc: &Document, id: u16) -> Result<Clip> {
    match doc.parse_char(id) {
        Some(Tag::DefineSound(s)) => {
            let skip = match s.format.compression {
                AudioCompression::Mp3 => 2.min(s.data.len()),
                _ => 0,
            };

            let seek = s.data.get(..skip).filter(|b| b.len() == 2).map(|b| i16::from_le_bytes([b[0], b[1]]).max(0) as usize).unwrap_or(0);

            Ok(Clip { format: s.format, blocks: vec![s.data[skip..].to_vec()], delay: seek, samples: Some(s.num_samples as usize) })
        }
        _ => bail!("character {id} is not a sound"),
    }
}

pub fn stream(doc: &Document, sprite: Option<u16>) -> Option<Clip> {
    let kids;
    let tags: &[RawTag] = match sprite {
        None => &doc.tags,
        Some(id) => {
            kids = doc.char_tag(id)?.kids();

            &kids
        }
    };
    let mut out: Option<Clip> = None;
    for t in tags.iter().filter(|t| matches!(t.kind(), Some(TagCode::SoundStreamHead | TagCode::SoundStreamHead2 | TagCode::SoundStreamBlock))) {
        match t.parse(doc.version()) {
            Ok(Tag::SoundStreamHead(h) | Tag::SoundStreamHead2(h)) if out.is_none() => out = Some(Clip { format: h.stream_format, blocks: Vec::new(), delay: 0, samples: None }),
            Ok(Tag::SoundStreamBlock(b)) => push_block(&mut out, b),
            _ => {}
        }
    }

    out.filter(|c| !c.blocks.is_empty())
}

fn push_block(out: &mut Option<Clip>, b: &[u8]) {
    if let Some(c) = out {
        let skip = match c.format.compression {
            AudioCompression::Mp3 => 4,
            _ => 0,
        };
        c.blocks.extend(b.get(skip..).map(<[u8]>::to_vec));
    }
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn take(&mut self, n: usize) -> Option<u32> {
        if self.pos + n > self.data.len() * 8 {
            return None;
        }

        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | (self.data[self.pos / 8] >> (7 - self.pos % 8) & 1) as u32;
            self.pos += 1;
        }

        Some(v)
    }
}

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282,
    1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const SHIFTS: [&[i32]; 4] = [&[-1, 2], &[-1, -1, 2, 4], &[-1, -1, -1, -1, 2, 4, 6, 8], &[-1, -1, -1, -1, -1, -1, -1, -1, 1, 2, 4, 6, 8, 10, 13, 16]];

fn adpcm(data: &[u8], stereo: bool, out: &mut Vec<i16>) {
    let mut b = Bits { data, pos: 0 };
    let size = b.take(2).unwrap_or(0) as usize + 2;
    let wide = 1 + stereo as usize;
    let table = SHIFTS[size - 2];
    let start = out.len();
    'packets: loop {
        let mut state = [(0i32, 0i32); 2];
        for s in state.iter_mut().take(wide) {
            match (b.take(16), b.take(6)) {
                (Some(v), Some(i)) => *s = (v as u16 as i16 as i32, i.min(88) as i32),
                _ => break 'packets,
            }
        }

        out.extend(state.iter().take(wide).map(|s| s.0 as i16));
        for _ in 0..4095 * wide {
            let ch = (out.len() - start) % wide;
            let code = match b.take(size) {
                Some(c) => c as i32,
                None => break 'packets,
            };
            let sign = 1 << (size - 1);
            let mag = code & (sign - 1);
            let step = STEPS[state[ch].1 as usize];
            let mut diff = step >> (size - 1);
            for bit in 0..size - 1 {
                if mag & (1 << (size - 2 - bit)) != 0 {
                    diff += step >> bit;
                }
            }

            let next = match code & sign {
                0 => state[ch].0 + diff,
                _ => state[ch].0 - diff,
            };
            state[ch] = (next.clamp(-32768, 32767), (state[ch].1 + table[mag as usize]).clamp(0, 88));
            out.push(state[ch].0 as i16);
        }
    }

    // A block ends on a byte, so its padding can read as a stray code; a left sample without its right one is one.
    out.truncate(out.len() - (out.len() - start) % wide);
}

fn mp3(data: Vec<u8>) -> Result<Pcm> {
    let src = MediaSourceStream::new(Box::new(std::io::Cursor::new(data)), Default::default());
    let mut reader = MpaReader::try_new(src, &FormatOptions::default()).map_err(|e| anyhow!("reading MP3: {e}"))?;
    let mut params = CodecParameters::new();
    params.for_codec(CODEC_TYPE_MP3);
    let params = reader.default_track().map(|t| t.codec_params.clone()).unwrap_or(params);
    let mut dec = <MpaDecoder as symphonia::core::codecs::Decoder>::try_new(&params, &DecoderOptions::default()).map_err(|e| anyhow!("MP3 decoder: {e}"))?;
    let mut out = Pcm::default();
    let mut next = || -> Option<Packet> { reader.next_packet().ok() };
    while let Some(p) = next() {
        use symphonia::core::codecs::Decoder;
        let audio = match dec.decode(&p) {
            Ok(a) => a,
            Err(_) => continue,
        };
        let spec = *audio.spec();
        out.rate = spec.rate;
        out.channels = spec.channels.count() as u16;
        let mut buf = SampleBuffer::<i16>::new(audio.capacity() as u64, spec);
        buf.copy_interleaved_ref(audio);
        out.samples.extend_from_slice(buf.samples());
    }

    match out.channels {
        0 => bail!("no MP3 frames could be decoded"),
        _ => Ok(out),
    }
}

impl Clip {
    pub fn pcm(&self) -> Result<Pcm> {
        let f = &self.format;
        let mut out = Pcm { rate: f.sample_rate as u32, channels: 1 + f.is_stereo as u16, samples: Vec::new() };
        match f.compression {
            AudioCompression::Uncompressed | AudioCompression::UncompressedUnknownEndian => {
                for b in &self.blocks {
                    match f.is_16_bit {
                        true => out.samples.extend(b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]))),
                        false => out.samples.extend(b.iter().map(|v| (*v as i16 - 128) << 8)),
                    }
                }
            }
            AudioCompression::Adpcm => {
                self.blocks.iter().for_each(|b| adpcm(b, f.is_stereo, &mut out.samples));
                if let Some(n) = self.samples.filter(|n| *n > 0) {
                    out.samples.truncate(n * out.channels as usize);
                }
            }
            AudioCompression::Mp3 => {
                let mut p = mp3(self.blocks.concat())?;
                let cut = match self.delay {
                    0 => 0,
                    n => (n + DECODER_DELAY) * p.channels as usize,
                };
                p.samples.drain(..cut.min(p.samples.len()));

                return Ok(p);
            }
            _ => bail!("{} audio can't be decoded, only exported as FLV", describe(f)),
        }

        Ok(out)
    }

    pub fn original(&self) -> Result<(&'static str, Vec<u8>)> {
        match self.format.compression {
            AudioCompression::Mp3 => Ok(("mp3", self.blocks.concat())),
            AudioCompression::Nellymoser16Khz | AudioCompression::Nellymoser8Khz | AudioCompression::Nellymoser | AudioCompression::Speex | AudioCompression::Aac | AudioCompression::G711ALawPCM | AudioCompression::G711MuLawPCM => Ok(("flv", super::video::audio_flv(self))),
            _ => Ok(("wav", self.pcm()?.wav())),
        }
    }
}

impl Pcm {
    pub fn seconds(&self) -> f64 {
        self.samples.len() as f64 / (self.rate.max(1) as f64 * self.channels.max(1) as f64)
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    pub fn wav(&self) -> Vec<u8> {
        let data = self.bytes();
        let frame = self.channels * 2;
        let mut out = Vec::with_capacity(data.len() + 44);
        out.extend(b"RIFF");
        out.extend((data.len() as u32 + 36).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(self.channels.to_le_bytes());
        out.extend(self.rate.to_le_bytes());
        out.extend((self.rate * frame as u32).to_le_bytes());
        out.extend(frame.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);

        out
    }
}
