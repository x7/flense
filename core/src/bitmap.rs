use std::io::Read;

use anyhow::{Result, anyhow, bail};
use flate2::read::ZlibDecoder;
use swf::{BitmapFormat, DefineBitsLossless, Tag, TagCode};

use crate::document::{Document, RawTag};

#[derive(Clone)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Jpeg,
    JpegAlpha,
    Png,
    Gif,
    Lossless,
}

fn inflate(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = ZlibDecoder::new(data).read_to_end(&mut out);

    out
}

pub fn sniff(data: &[u8]) -> Source {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        return Source::Png;
    }

    if data.starts_with(b"GIF8") {
        return Source::Gif;
    }

    Source::Jpeg
}

pub fn clean_jpeg(data: &[u8]) -> Vec<u8> {
    let data = data.strip_prefix(&[0xff, 0xd9, 0xff, 0xd8]).map(|rest| [&[0xff, 0xd8], rest].concat()).unwrap_or_else(|| data.to_vec());
    let mut out = data.get(..2).unwrap_or_default().to_vec();
    let mut pos = 2;
    while pos + 4 <= data.len() {
        let junk = data[pos..].starts_with(&[0xff, 0xd9, 0xff, 0xd8]);
        if junk {
            pos += 4;
            continue;
        }

        if data[pos] != 0xff || data[pos + 1] == 0xda {
            break;
        }

        if matches!(data[pos + 1], 0xd8 | 0xd9 | 0xff) {
            pos += pick_skip(data[pos + 1]);
            continue;
        }

        let len = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize + 2;
        let stop = (pos + len).min(data.len());
        out.extend_from_slice(&data[pos..stop]);
        pos = stop;
    }

    out.extend_from_slice(&data[pos.min(data.len())..]);

    out
}

fn pick_skip(marker: u8) -> usize {
    match marker {
        0xff => 1,
        _ => 2,
    }
}

fn join_tables(tables: Option<&[u8]>, data: &[u8]) -> Vec<u8> {
    let tables = tables.filter(|t| t.len() > 4).map(clean_jpeg).unwrap_or_default();
    if tables.is_empty() {
        return clean_jpeg(data);
    }

    let head = tables.strip_suffix(&[0xff, 0xd9]).unwrap_or(&tables);
    let body = data.strip_prefix(&[0xff, 0xd8]).unwrap_or(data);

    clean_jpeg(&[head, body].concat())
}

fn decode_packed(data: &[u8]) -> Result<Bitmap> {
    let img = image::load_from_memory(data)?.to_rgba8();

    Ok(Bitmap { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

fn unmultiply(v: u8, a: u8) -> u8 {
    match a {
        0 => 0,
        255 => v,
        _ => ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8,
    }
}

fn push_argb(out: &mut Vec<u8>, r: u8, g: u8, b: u8, a: u8) {
    out.extend_from_slice(&[unmultiply(r, a), unmultiply(g, a), unmultiply(b, a), a]);
}

pub fn lossless(tag: &DefineBitsLossless<&[u8]>) -> Result<Bitmap> {
    let data = inflate(tag.data);
    let (w, h) = (tag.width as usize, tag.height as usize);
    let alpha = tag.version == 2;
    let mut rgba = Vec::with_capacity(w * h * 4);
    match tag.format {
        BitmapFormat::ColorMap8 { num_colors } => {
            let step = 3 + alpha as usize;
            let table = (num_colors as usize + 1) * step;
            let stride = (w + 3) & !3;
            for y in 0..h {
                for x in 0..w {
                    let idx = data.get(table + y * stride + x).copied().unwrap_or(0) as usize;
                    let c = data.get(idx * step..idx * step + step).filter(|_| idx <= num_colors as usize).unwrap_or(&[0, 0, 0, 0][..step]);
                    push_argb(&mut rgba, c[0], c[1], c[2], c.get(3).copied().unwrap_or(255));
                }
            }
        }
        BitmapFormat::Rgb15 => {
            let stride = (w * 2 + 3) & !3;
            for i in (0..h).flat_map(|y| (0..w).map(move |x| y * stride + x * 2)) {
                let v = data.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]])).unwrap_or(0);
                let ch = |shift: u16| (((v >> shift) & 31) as u32 * 255 / 31) as u8;
                rgba.extend_from_slice(&[ch(10), ch(5), ch(0), 255]);
            }
        }
        BitmapFormat::Rgb32 => {
            for i in 0..w * h {
                let c = data.get(i * 4..i * 4 + 4).unwrap_or(&[0, 0, 0, 0]);
                let a = match alpha {
                    true => c[0],
                    false => 255,
                };
                push_argb(&mut rgba, c[1], c[2], c[3], a);
            }
        }
    }

    Ok(Bitmap { width: w as u32, height: h as u32, rgba })
}

pub fn original(doc: &Document, tag: &RawTag) -> Result<(Source, Vec<u8>)> {
    let packed = |data: &[u8]| match sniff(data) {
        Source::Jpeg => (Source::Jpeg, clean_jpeg(data)),
        other => (other, data.to_vec()),
    };
    match tag.parse(doc.version())? {
        Tag::DefineBits { jpeg_data, .. } => {
            let tables = doc.find(TagCode::JpegTables).map(|t| t.body());

            Ok((Source::Jpeg, join_tables(tables, jpeg_data)))
        }
        Tag::DefineBitsJpeg2 { jpeg_data, .. } => Ok(packed(jpeg_data)),
        Tag::DefineBitsJpeg3(b) if b.alpha_data.is_empty() => Ok(packed(b.data)),
        Tag::DefineBitsJpeg3(b) => match packed(b.data) {
            (Source::Jpeg, data) => Ok((Source::JpegAlpha, data)),
            other => Ok(other),
        },
        Tag::DefineBitsLossless(b) => Ok((Source::Lossless, b.data.to_vec())),
        _ => bail!("not an image tag"),
    }
}

pub fn decode(doc: &Document, id: u16) -> Result<Bitmap> {
    let tag = doc.char_tag(id).ok_or_else(|| anyhow!("no character {id}"))?;
    if let Tag::DefineBitsLossless(b) = tag.parse(doc.version())? {
        return lossless(&b);
    }

    let (source, data) = original(doc, tag)?;
    let mut bmp = decode_packed(&data)?;
    if source != Source::JpegAlpha {
        return Ok(bmp);
    }

    if let Tag::DefineBitsJpeg3(b) = tag.parse(doc.version())? {
        for (px, a) in bmp.rgba.chunks_exact_mut(4).zip(inflate(b.alpha_data)) {
            let rgb = [unmultiply(px[0], a), unmultiply(px[1], a), unmultiply(px[2], a)];
            px[..3].copy_from_slice(&rgb);
            px[3] = a;
        }
    }

    Ok(bmp)
}
