use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use h263_rs::parser::H263Reader;
use h263_rs::{DecoderOption, H263State, PictureOption};
use h263_rs_deblock::deblock::{QUANT_TO_STRENGTH, deblock};
use nihav_codec_support::codecs::{NABufferRef, NABufferType, NAVideoBuffer, NAVideoInfo, YUV420_FORMAT};
use nihav_core::codecs::NADecoderSupport;
use nihav_duck::codecs::vp6::{VP6BR, VP56Decoder, VP56Parser};
use nihav_duck::codecs::vpcommon::{BoolCoder, VP_YUVA420_FORMAT};
use swf::{DefineVideoStream, Tag, TagCode, VideoCodec, VideoDeblocking};
use tiny_skia::{ColorU8, Pixmap, PremultipliedColorU8};

use crate::document::Document;

#[derive(Clone)]
pub struct Packet {
    pub num: u16,
    pub data: Vec<u8>,
}

pub fn packets(doc: &Document, id: u16) -> Vec<Packet> {
    let mut all = doc.tags.clone();
    all.extend(doc.tags.iter().flat_map(|t| t.kids()));
    let mut out: Vec<Packet> = all.iter().filter(|t| t.kind() == Some(TagCode::VideoFrame) && t.lead_id() == Some(id)).filter_map(|t| match t.parse(doc.version()) {
        Ok(Tag::VideoFrame(f)) => Some(Packet { num: f.frame_num, data: f.data.to_vec() }),
        _ => None,
    }).collect();
    out.sort_by_key(|p| p.num);

    out
}

pub fn is_key(codec: VideoCodec, data: &[u8]) -> bool {
    let bit = |at: usize| data.get(at / 8).is_some_and(|b| b >> (7 - at % 8) & 1 == 1);
    match codec {
        VideoCodec::H263 => {
            let size = (30..33).fold(0, |a, i| a << 1 | bit(i) as usize);
            let skip = match size {
                0 => 16,
                1 => 32,
                _ => 0,
            };

            !bit(33 + skip) && !bit(34 + skip)
        }
        VideoCodec::Vp6 => data.first().is_some_and(|b| b & 0x80 == 0),
        VideoCodec::Vp6WithAlpha => data.get(3).is_some_and(|b| b & 0x80 == 0),
        _ => data.first().is_some_and(|b| b >> 4 == 1),
    }
}

struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
}

impl Plane<'_> {
    fn at(&self, x: usize, y: usize) -> f32 {
        self.data.get(y * self.stride + x).copied().unwrap_or(128) as f32
    }
}

fn from_yuv((w, h): (usize, usize), planes: &[Plane; 3], alpha: Option<&Plane>) -> Option<Pixmap> {
    let mut pix = Pixmap::new(w as u32, h as u32)?;
    for (i, px) in pix.pixels_mut().iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        let l = (planes[0].at(x, y) - 16.0) * 1.164;
        let (b, r) = (planes[1].at(x / 2, y / 2) - 128.0, planes[2].at(x / 2, y / 2) - 128.0);
        let c = |v: f32| v.round().clamp(0.0, 255.0) as u8;
        let a = alpha.map(|p| p.at(x, y) as u8).unwrap_or(255);
        let part = |v: f32| c(v).min(a);
        *px = PremultipliedColorU8::from_rgba(part(l + 1.596 * r), part(l - 0.391 * b - 0.813 * r), part(l + 2.018 * b), a).unwrap_or(PremultipliedColorU8::TRANSPARENT);
    }

    Some(pix)
}

struct Sorenson {
    state: H263State,
    smooth: VideoDeblocking,
}

impl Sorenson {
    fn next(&mut self, data: &[u8]) -> Result<Pixmap> {
        self.state.decode_next_picture(&mut H263Reader::from_source(data)).map_err(|e| anyhow!("{e}"))?;
        let pic = self.state.get_last_picture().ok_or_else(|| anyhow!("no picture"))?;
        let (w, h) = pic.format().into_width_and_height().ok_or_else(|| anyhow!("no size"))?;
        let (w, h) = (w as usize, h as usize);
        let half = pic.chroma_samples_per_row();
        let (y, b, r) = pic.as_yuv();
        let head = pic.as_header();
        let soften = match self.smooth {
            VideoDeblocking::UseVideoPacketValue => head.options.contains(PictureOption::USE_DEBLOCKER),
            VideoDeblocking::None => false,
            _ => true,
        };
        let strength = QUANT_TO_STRENGTH.get(head.quantizer as usize).copied().unwrap_or(0);
        let clean = |p: &[u8], w: usize| match soften {
            true => deblock(p, w, strength),
            false => p.to_vec(),
        };
        let (y, b, r) = (clean(y, w), clean(b, half), clean(r, half));
        let planes = [Plane { data: &y, stride: w }, Plane { data: &b, stride: half }, Plane { data: &r, stride: half }];

        from_yuv((w, h), &planes, None).ok_or_else(|| anyhow!("no size"))
    }
}

struct Vp6 {
    alpha: bool,
    size: (usize, usize),
    decoder: VP56Decoder,
    support: NADecoderSupport,
    bits: VP6BR,
    ready: bool,
    last: Option<NABufferRef<NAVideoBuffer<u8>>>,
}

impl Vp6 {
    fn new(alpha: bool, size: (usize, usize)) -> Vp6 {
        Vp6 { alpha, size, decoder: VP56Decoder::new(6, alpha, true), support: NADecoderSupport::new(), bits: VP6BR::new(), ready: false, last: None }
    }

    fn open(&mut self, data: &[u8]) -> Result<()> {
        let fail = |e| anyhow!("{e:?}");
        let mut coder = BoolCoder::new(data.get(self.alpha as usize * 3..).unwrap_or(&[])).map_err(fail)?;
        let head = self.bits.parse_header(&mut coder).map_err(fail)?;
        let format = match self.alpha {
            true => VP_YUVA420_FORMAT,
            false => YUV420_FORMAT,
        };
        let info = NAVideoInfo::new(head.mb_w as usize * 16, head.mb_h as usize * 16, true, format);
        self.decoder.init(&mut self.support, info).map_err(fail)?;
        self.ready = true;

        Ok(())
    }

    fn next(&mut self, data: &[u8]) -> Result<Pixmap> {
        if !self.ready {
            self.open(data)?;
        }

        if data.len() > self.alpha as usize * 3 {
            let made = self.decoder.decode_frame(&mut self.support, data, &mut self.bits).map_err(|e| anyhow!("{e:?}"))?;
            match made.0 {
                NABufferType::Video(b) => self.last = Some(b),
                _ => bail!("odd picture format"),
            }
        }

        let frame = self.last.as_ref().ok_or_else(|| anyhow!("no picture yet"))?;
        let all = frame.get_data();
        let plane = |i: usize| Plane { data: all.get(frame.get_offset(i)..).unwrap_or(&[]), stride: frame.get_stride(i) };
        let full = frame.get_dimensions(0);
        let size = (self.size.0.min(full.0), self.size.1.min(full.1));
        let alpha = self.alpha.then(|| plane(3));

        from_yuv(size, &[plane(0), plane(1), plane(2)], alpha.as_ref()).ok_or_else(|| anyhow!("no size"))
    }
}

#[derive(Default)]
struct Screen {
    last: Option<Pixmap>,
}

impl Screen {
    fn next(&mut self, data: &[u8]) -> Result<Pixmap> {
        let short = |at: usize| data.get(at..at + 2).map(|b| (b[0] as usize) << 8 | b[1] as usize).ok_or_else(|| anyhow!("the frame is cut short"));
        let (a, b) = (short(1)?, short(3)?);
        let (bw, w, bh, h) = (((a >> 12) + 1) * 16, a & 0xfff, ((b >> 12) + 1) * 16, b & 0xfff);
        let old = self.last.take().filter(|p| (p.width() as usize, p.height() as usize) == (w, h));
        let mut pix = old.or_else(|| Pixmap::new(w as u32, h as u32)).ok_or_else(|| anyhow!("no size"))?;
        let mut at = 5;
        for row in 0..h.div_ceil(bh) {
            for col in 0..w.div_ceil(bw) {
                let len = short(at)?;
                let body = data.get(at + 2..at + 2 + len).ok_or_else(|| anyhow!("the frame is cut short"))?;
                at += 2 + len;
                let (x, y) = (col * bw, row * bh);
                paste(&mut pix, body, (x, y), (bw.min(w - x), bh.min(h - y)))?;
            }
        }

        self.last = Some(pix.clone());

        Ok(pix)
    }
}

fn paste(pix: &mut Pixmap, body: &[u8], (x, y): (usize, usize), (w, h): (usize, usize)) -> Result<()> {
    if body.is_empty() {
        return Ok(());
    }

    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(body).take((w * h * 3) as u64).read_to_end(&mut raw)?;
    let (full, tall) = (pix.width() as usize, pix.height() as usize);
    let out = pix.pixels_mut();
    for (i, c) in raw.chunks_exact(3).enumerate() {
        let spot = (tall - 1 - y - i / w) * full + x + i % w;
        out[spot] = ColorU8::from_rgba(c[2], c[1], c[0], 255).premultiply();
    }

    Ok(())
}

enum Codec {
    Sorenson(Box<Sorenson>),
    Vp6(Box<Vp6>),
    Screen(Screen),
}

impl Codec {
    fn of(v: &DefineVideoStream) -> Option<Codec> {
        let size = (v.width as usize, v.height as usize);

        match v.codec {
            VideoCodec::H263 => Some(Codec::Sorenson(Box::new(Sorenson { state: H263State::new(DecoderOption::SORENSON_SPARK_BITSTREAM), smooth: v.deblocking }))),
            VideoCodec::Vp6 | VideoCodec::Vp6WithAlpha => Some(Codec::Vp6(Box::new(Vp6::new(v.codec == VideoCodec::Vp6WithAlpha, size)))),
            VideoCodec::ScreenVideo => Some(Codec::Screen(Screen::default())),
            _ => None,
        }
    }

    fn next(&mut self, data: &[u8]) -> Result<Pixmap> {
        match self {
            Codec::Sorenson(d) => d.next(data),
            Codec::Vp6(d) => d.next(data),
            Codec::Screen(d) => d.next(data),
        }
    }
}

pub struct Reel {
    codec: Codec,
    packets: Vec<Packet>,
    keys: Vec<bool>,
    at: Option<usize>,
    last: Option<Arc<Pixmap>>,
}

impl Reel {
    pub fn open(doc: &Document, id: u16) -> Option<Reel> {
        let info = match doc.parse_char(id) {
            Some(Tag::DefineVideoStream(v)) => v,
            _ => return None,
        };
        let packets = packets(doc, id);
        let keys = packets.iter().map(|p| is_key(info.codec, &p.data)).collect();

        Some(Reel { codec: Codec::of(&info)?, packets, keys, at: None, last: None })
    }

    pub fn show(&mut self, num: u16) -> Option<Arc<Pixmap>> {
        let want = self.packets.partition_point(|p| p.num <= num).checked_sub(1)?;
        if self.at == Some(want) {
            return self.last.clone();
        }

        let key = self.keys[..=want].iter().rposition(|k| *k).unwrap_or(0);
        let from = match self.at {
            Some(a) if a < want => key.max(a + 1),
            _ => key,
        };
        for i in from..=want {
            let made = catch_unwind(AssertUnwindSafe(|| self.codec.next(&self.packets[i].data)));
            if let Ok(Ok(p)) = made {
                self.last = Some(Arc::new(p));
            }
        }

        self.at = Some(want);

        self.last.clone()
    }
}
