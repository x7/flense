use anyhow::{Result, anyhow};
use swf::{AudioCompression, Tag, VideoCodec};

use super::sound::Clip;
use crate::document::Document;
use crate::video::{is_key, packets};

fn flv(video: bool, audio: bool) -> Vec<u8> {
    vec![b'F', b'L', b'V', 1, video as u8 | (audio as u8) << 2, 0, 0, 0, 9, 0, 0, 0, 0]
}

fn push(out: &mut Vec<u8>, kind: u8, ms: u32, body: &[u8]) {
    let start = out.len();
    out.push(kind);
    out.extend(&(body.len() as u32).to_be_bytes()[1..]);
    out.extend(&ms.to_be_bytes()[1..]);
    out.push((ms >> 24) as u8);
    out.extend([0; 3]);
    out.extend(body);
    let len = (out.len() - start) as u32;
    out.extend(len.to_be_bytes());
}

pub fn audio_flv(clip: &Clip) -> Vec<u8> {
    let f = &clip.format;
    let rate = match f.sample_rate {
        0..=5512 => 0,
        5513..=11025 => 1,
        11026..=22050 => 2,
        _ => 3,
    };
    let codec = match f.compression {
        AudioCompression::Nellymoser16Khz => 4,
        AudioCompression::Nellymoser8Khz => 5,
        AudioCompression::Nellymoser => 6,
        AudioCompression::Speex => 11,
        AudioCompression::Mp3 => 2,
        AudioCompression::Aac => 10,
        AudioCompression::G711ALawPCM => 7,
        AudioCompression::G711MuLawPCM => 8,
        AudioCompression::Adpcm => 1,
        AudioCompression::Uncompressed | AudioCompression::UncompressedUnknownEndian => 3,
    };
    let head = codec << 4 | rate << 2 | (f.is_16_bit as u8) << 1 | f.is_stereo as u8;
    let mut out = flv(false, true);
    let per_chunk = 256.0 / (f.sample_rate.max(1) as f64) * 1000.0;
    let mut ms = 0.0;
    for b in &clip.blocks {
        for part in b.chunks(64) {
            let mut body = vec![head];
            body.extend(part);
            push(&mut out, 8, ms as u32, &body);
            ms += per_chunk;
        }
    }

    out
}

pub fn extract(doc: &Document, id: u16) -> Result<Vec<u8>> {
    let info = match doc.parse_char(id) {
        Some(Tag::DefineVideoStream(v)) => v,
        _ => return Err(anyhow!("character {id} is not a video")),
    };
    let mut out = flv(true, false);
    let fps = doc.fps().max(0.01);
    for f in packets(doc, id) {
        let kind = match is_key(info.codec, &f.data) || f.num == 0 {
            true => 1,
            false => 2,
        };
        let mut body = match info.codec {
            VideoCodec::ScreenVideo | VideoCodec::ScreenVideoV2 => Vec::new(),
            codec => vec![kind << 4 | codec as u8],
        };
        if matches!(info.codec, VideoCodec::Vp6 | VideoCodec::Vp6WithAlpha) {
            body.push(0);
        }

        body.extend(f.data);
        push(&mut out, 9, (f.num as f64 * 1000.0 / fps) as u32, &body);
    }

    Ok(out)
}
