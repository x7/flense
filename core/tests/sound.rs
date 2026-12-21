mod common;

use common::movie;
use flense_core::export::sound;
use swf::{AudioCompression, Sound, SoundFormat, SoundStreamHead, Tag};

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    bits: usize,
}

impl Writer {
    fn put(&mut self, value: u32, n: usize) {
        for i in (0..n).rev() {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= ((value >> i & 1) as u8) << (7 - self.bits % 8);
            self.bits += 1;
        }
    }
}

// One ADPCM block whose channels start at `starts` with step index 0 and then hold `frames - 1` codes each.
// A zero code nudges a channel up by 7 >> (size - 1), the bare sign bit nudges it down by the same.
fn block(size: usize, starts: &[i16], frames: usize) -> Vec<u8> {
    let mut w = Writer::default();
    w.put(size as u32 - 2, 2);
    for s in starts {
        w.put(*s as u16 as u32, 16);
        w.put(0, 6);
    }
    for _ in 1..frames {
        for c in 0..starts.len() {
            w.put([0, 1 << (size - 1)][c], size);
        }
    }

    w.bytes
}

fn expect(size: usize, starts: &[i16], frames: usize) -> Vec<i16> {
    let step = 7 >> (size - 1);
    (0..frames as i16).flat_map(|f| starts.iter().enumerate().map(move |(c, s)| [s + f * step, s - f * step][c])).collect()
}

fn format(stereo: bool) -> SoundFormat {
    SoundFormat { compression: AudioCompression::Adpcm, sample_rate: 22050, is_stereo: stereo, is_16_bit: true }
}

#[test]
fn adpcm_stream_blocks_keep_their_channels_apart() {
    // 3-bit stereo with 10 frames leaves 4 bits of padding, room for one stray left-channel code.
    let (one, two) = (block(3, &[1000, -1000], 10), block(3, &[2000, -2000], 10));
    let head = SoundStreamHead { stream_format: format(true), playback_format: format(true), num_samples_per_block: 10, latency_seek: 0 };
    let doc = movie(&[Tag::SoundStreamHead(head), Tag::SoundStreamBlock(&one), Tag::ShowFrame, Tag::SoundStreamBlock(&two), Tag::ShowFrame]);
    let pcm = sound::stream(&doc, None).unwrap().pcm().unwrap();
    assert_eq!(pcm.samples, [expect(3, &[1000, -1000], 10), expect(3, &[2000, -2000], 10)].concat());
}

#[test]
fn adpcm_sounds_stop_at_their_sample_count() {
    // 4-bit mono with 4 samples leaves 4 bits of padding, which is not a fifth sample.
    let data = block(4, &[500], 4);
    let doc = movie(&[Tag::DefineSound(Sound { id: 1, format: format(false), num_samples: 4, data: &data }), Tag::ShowFrame]);
    let pcm = sound::clip(&doc, 1).unwrap().pcm().unwrap();
    assert_eq!(pcm.samples, expect(4, &[500], 4));
    assert_eq!(pcm.seconds(), 4.0 / 22050.0);
}
