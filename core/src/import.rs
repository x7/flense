use std::collections::BTreeMap;
use std::io::Write;

use anyhow::{Result, anyhow, bail};
use flate2::{Compression, write::ZlibEncoder};
use swf::{
    AudioCompression, BitmapFormat, Color, DefineBitsLossless, FillStyle, Fixed8, Fixed16, Font, FontFlag, FontLayout, Glyph, GlyphEntry, Gradient, GradientInterpolation, GradientRecord, GradientSpread, Language, LineCapStyle, LineJoinStyle, LineStyle,
    Matrix, Point, PointDelta, Rectangle, Shape, ShapeFlag, ShapeRecord, ShapeStyles, Sound, SoundFormat, StyleChangeData, SwfStr, Tag, TextRecord, Twips,
};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::probe::Hint;
use usvg::tiny_skia_path::{LineCap, LineJoin, Path, PathBuilder, PathSegment, Stroke, StrokeDash};

use crate::clip::{self, Area, Fit, Region, combine};
use crate::document::{Document, RawTag};
use crate::edit::encode;
use crate::export::{sound::Pcm, svg};
use crate::font::FontData;

fn zip(data: &[u8]) -> Result<Vec<u8>> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
    z.write_all(data)?;

    Ok(z.finish()?)
}

pub fn size_of(data: &[u8]) -> Result<(u32, u32)> {
    let r = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;

    r.into_dimensions().map_err(|e| anyhow!("not a readable image: {e}"))
}

pub fn image(id: u16, data: &[u8], version: u8) -> Result<RawTag> {
    let (w, h) = size_of(data)?;
    if w > 0xffff || h > 0xffff {
        bail!("{w} x {h} is too big for a SWF image");
    }

    if data.starts_with(&[0xff, 0xd8]) {
        return encode(&Tag::DefineBitsJpeg2 { id, jpeg_data: data }, version);
    }

    let pic = image::load_from_memory(data)?.into_rgba8();
    let raw: Vec<u8> = pic.pixels().flat_map(|p| {
        let a = p[3] as u32;
        let by = |c: u8| ((c as u32 * a + 127) / 255) as u8;

        [p[3], by(p[0]), by(p[1]), by(p[2])]
    }).collect();
    let packed = zip(&raw)?;
    let tag = DefineBitsLossless { version: 2, id, format: BitmapFormat::Rgb32, width: w as u16, height: h as u16, data: packed.as_slice() };

    encode(&Tag::DefineBitsLossless(tag), version)
}

struct Mp3 {
    rate: u32,
    stereo: bool,
    samples: u32,
    start: usize,
}

fn mp3_frame(h: &[u8]) -> Option<(usize, u32, bool, u32)> {
    let fits = h.len() >= 4 && h[0] == 0xff && h[1] & 0xe0 == 0xe0 && h[1] & 6 == 2;
    if !fits {
        return None;
    }

    let version = (h[1] >> 3) & 3;
    let one = version == 3;
    let table: [u32; 15] = match one {
        true => [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
        false => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    };
    let bits = *table.get((h[2] >> 4) as usize).filter(|b| **b > 0)? * 1000;
    let base = *[44100, 48000, 32000].get(((h[2] >> 2) & 3) as usize)?;
    let rate = match version {
        3 => base,
        2 => base / 2,
        0 => base / 4,
        _ => return None,
    };
    let samples = match one {
        true => 1152,
        false => 576,
    };
    let pad = ((h[2] >> 1) & 1) as u32;

    Some(((samples / 8 * bits / rate + pad) as usize, rate, h[3] >> 6 != 3, samples))
}

fn mp3_info(data: &[u8]) -> Option<Mp3> {
    let mut at = match data.starts_with(b"ID3") && data.len() > 10 {
        true => 10 + data[6..10].iter().fold(0usize, |n, b| n << 7 | (*b & 0x7f) as usize),
        false => 0,
    };
    while at + 4 < data.len() && mp3_frame(&data[at..]).is_none_or(|f| data.get(at + f.0..).is_none_or(|n| !n.is_empty() && mp3_frame(n).is_none())) {
        at += 1;
    }

    let (_, rate, stereo, _) = mp3_frame(data.get(at..)?)?;
    let mut out = Mp3 { rate, stereo, samples: 0, start: at };
    while let Some((len, r, _, n)) = data.get(at..).and_then(mp3_frame) {
        if r != rate {
            return None;
        }

        out.samples += n;
        at += len;
    }

    (out.samples > 0).then_some(out)
}

pub fn decode(data: &[u8]) -> Result<Pcm> {
    let src = MediaSourceStream::new(Box::new(std::io::Cursor::new(data.to_vec())), Default::default());
    let found = symphonia::default::get_probe().format(&Hint::new(), src, &Default::default(), &Default::default()).map_err(|e| anyhow!("not a readable sound: {e}"))?;
    let mut reader = found.format;
    let track = reader.default_track().ok_or_else(|| anyhow!("no audio track in that file"))?.clone();
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &Default::default()).map_err(|e| anyhow!("{e}"))?;
    let mut out = Pcm::default();
    while let Ok(p) = reader.next_packet() {
        let audio = match dec.decode(&p) {
            Ok(a) if p.track_id() == track.id => a,
            _ => continue,
        };
        let spec = *audio.spec();
        out.rate = spec.rate;
        out.channels = spec.channels.count() as u16;
        let mut buf = SampleBuffer::<i16>::new(audio.capacity() as u64, spec);
        buf.copy_interleaved_ref(audio);
        out.samples.extend_from_slice(buf.samples());
    }

    match out.samples.is_empty() {
        true => bail!("there is no sound in that file"),
        false => Ok(out),
    }
}

fn resample(p: &Pcm, rate: u32) -> Vec<i16> {
    let ch = p.channels.max(1) as usize;
    let keep = ch.min(2);
    let frames = p.samples.len() / ch;
    let count = (frames as u64 * rate as u64 / p.rate.max(1) as u64) as usize;
    let at = |f: usize, c: usize| p.samples.get(f.min(frames.saturating_sub(1)) * ch + c).copied().unwrap_or(0) as f64;
    let mut out = Vec::with_capacity(count * keep);
    for i in 0..count {
        let pos = i as f64 * p.rate as f64 / rate as f64;
        let (f, part) = (pos as usize, pos.fract());
        out.extend((0..keep).map(|c| (at(f, c) * (1.0 - part) + at(f + 1, c) * part).round() as i16));
    }

    out
}

pub fn sound(id: u16, data: &[u8], version: u8) -> Result<RawTag> {
    let rates = [11025, 22050, 44100];
    let info = match data.starts_with(b"RIFF") || data.starts_with(b"OggS") || data.starts_with(b"fLaC") {
        true => None,
        false => mp3_info(data).filter(|m| rates.contains(&m.rate)),
    };
    if let Some(m) = info {
        let body = [&[0, 0], &data[m.start..]].concat();
        let format = SoundFormat { compression: AudioCompression::Mp3, sample_rate: m.rate as u16, is_stereo: m.stereo, is_16_bit: true };

        return encode(&Tag::DefineSound(Sound { id, format, num_samples: m.samples, data: &body }), version);
    }

    let pcm = decode(data)?;
    let rate = rates.into_iter().min_by_key(|r| (pcm.rate.abs_diff(*r), u32::MAX - r)).unwrap_or(44100);
    let samples = resample(&pcm, rate);
    let stereo = pcm.channels > 1;
    let body: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let format = SoundFormat { compression: AudioCompression::Uncompressed, sample_rate: rate as u16, is_stereo: stereo, is_16_bit: true };
    let num_samples = (samples.len() / (1 + stereo as usize)) as u32;

    encode(&Tag::DefineSound(Sound { id, format, num_samples, data: &body }), version)
}

pub struct Pen {
    at: (i32, i32),
    start: (i32, i32),
    pub out: Vec<ShapeRecord>,
    k: f64,
    flip: f64,
    low: (i32, i32),
    high: (i32, i32),
    change: Option<StyleChangeData>,
    lines: bool,
    inked: bool,
}

fn restyle(line: u32) -> StyleChangeData {
    StyleChangeData { move_to: None, fill_style_0: None, fill_style_1: None, line_style: Some(line), new_styles: None }
}

impl Pen {
    pub fn new(k: f64, flip: f64, lines: bool) -> Pen {
        Pen { at: (0, 0), start: (0, 0), out: Vec::new(), k, flip, low: (i32::MAX, i32::MAX), high: (i32::MIN, i32::MIN), change: None, lines, inked: false }
    }

    fn pt(&mut self, x: f64, y: f64) -> (i32, i32) {
        let p = ((x * self.k).round() as i32, (y * self.k * self.flip).round() as i32);
        self.low = (self.low.0.min(p.0), self.low.1.min(p.1));
        self.high = (self.high.0.max(p.0), self.high.1.max(p.1));

        p
    }

    fn to(&mut self, x: f64, y: f64) {
        self.shut();
        let p = self.pt(x, y);
        let mut c = self.change.take().unwrap_or(StyleChangeData { move_to: None, fill_style_0: None, fill_style_1: None, line_style: None, new_styles: None });
        c.move_to = Some(Point::new(Twips::new(p.0), Twips::new(p.1)));
        self.out.push(ShapeRecord::StyleChange(Box::new(c)));
        (self.at, self.start) = (p, p);
    }

    fn line_to(&mut self, p: (i32, i32)) {
        while self.at != p {
            let step = |d: i32| d.clamp(-65535, 65535);
            let d = (step(p.0 - self.at.0), step(p.1 - self.at.1));
            self.out.push(ShapeRecord::StraightEdge { delta: PointDelta::new(Twips::new(d.0), Twips::new(d.1)) });
            self.at = (self.at.0 + d.0, self.at.1 + d.1);
        }
    }

    fn line(&mut self, x: f64, y: f64) {
        let p = self.pt(x, y);
        self.line_to(p);
    }

    fn quad(&mut self, cx: f64, cy: f64, x: f64, y: f64) {
        let (c, p) = (self.pt(cx, cy), self.pt(x, y));
        let far = [c.0 - self.at.0, c.1 - self.at.1, p.0 - c.0, p.1 - c.1].iter().any(|d| d.abs() > 65535);
        if far {
            return self.line_to(p);
        }

        if self.at == p && self.at == c {
            return;
        }

        self.out.push(ShapeRecord::CurvedEdge {
            control_delta: PointDelta::new(Twips::new(c.0 - self.at.0), Twips::new(c.1 - self.at.1)),
            anchor_delta: PointDelta::new(Twips::new(p.0 - c.0), Twips::new(p.1 - c.1)),
        });
        self.at = p;
    }

    fn cubic(&mut self, from: (f64, f64), a: (f64, f64), b: (f64, f64), to: (f64, f64)) {
        let bend = ((from.0 - 3.0 * a.0 + 3.0 * b.0 - to.0).powi(2) + (from.1 - 3.0 * a.1 + 3.0 * b.1 - to.1).powi(2)).sqrt() * self.k;
        let parts = ((bend * 0.05).cbrt().ceil() as usize).clamp(1, 24);
        let at = |t: f64| {
            let u = 1.0 - t;
            let f = |p: f64, q: f64, r: f64, s: f64| u * u * u * p + 3.0 * u * u * t * q + 3.0 * u * t * t * r + t * t * t * s;

            (f(from.0, a.0, b.0, to.0), f(from.1, a.1, b.1, to.1))
        };
        let slope = |t: f64| {
            let u = 1.0 - t;
            let f = |p: f64, q: f64, r: f64, s: f64| 3.0 * u * u * (q - p) + 6.0 * u * t * (r - q) + 3.0 * t * t * (s - r);

            (f(from.0, a.0, b.0, to.0), f(from.1, a.1, b.1, to.1))
        };
        let step = 1.0 / parts as f64;
        for i in 0..parts {
            let (t0, t1) = (i as f64 * step, (i + 1) as f64 * step);
            let (p0, p1, d0, d1) = (at(t0), at(t1), slope(t0), slope(t1));
            let c = ((p0.0 + p1.0) / 2.0 + (d0.0 - d1.0) * step / 4.0, (p0.1 + p1.1) / 2.0 + (d0.1 - d1.1) * step / 4.0);
            self.quad(c.0, c.1, p1.0, p1.1);
        }
    }

    fn shut(&mut self) {
        if self.lines || self.at == self.start {
            return;
        }

        if self.inked {
            self.out.push(ShapeRecord::StyleChange(Box::new(restyle(0))));
            self.change = Some(restyle(1));
        }

        self.line_to(self.start);
    }

    fn bounds(&self) -> Rectangle<Twips> {
        match self.low.0 > self.high.0 {
            true => Rectangle { x_min: Twips::ZERO, x_max: Twips::ZERO, y_min: Twips::ZERO, y_max: Twips::ZERO },
            false => Rectangle { x_min: Twips::new(self.low.0), x_max: Twips::new(self.high.0), y_min: Twips::new(self.low.1), y_max: Twips::new(self.high.1) },
        }
    }
}

struct GlyphPen {
    pen: Pen,
    last: (f64, f64),
}

impl ttf_parser::OutlineBuilder for GlyphPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.last = (x as f64, y as f64);
        self.pen.to(self.last.0, self.last.1);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.last = (x as f64, y as f64);
        self.pen.line(self.last.0, self.last.1);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.last = (x as f64, y as f64);
        self.pen.quad(cx as f64, cy as f64, x as f64, y as f64);
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let from = self.last;
        self.last = (x as f64, y as f64);
        self.pen.cubic(from, (ax as f64, ay as f64), (bx as f64, by as f64), self.last);
    }

    fn close(&mut self) {
        self.pen.shut();
    }
}

fn face_name(face: &ttf_parser::Face) -> String {
    let pick = |id: u16| face.names().into_iter().filter(|n| n.name_id == id).find_map(|n| n.to_string());

    pick(1).unwrap_or_else(|| "Font".into())
}

pub fn font(doc: &Document, id: u16, data: &[u8], extra: &str) -> Result<RawTag> {
    let mut old = FontData::load(doc, id).ok_or_else(|| anyhow!("font {id} can't be replaced"))?;
    if old.codes.is_empty() {
        bail!("font {id} has no character codes, so its glyphs can't be matched");
    }

    let more: Vec<u16> = extra.encode_utf16().filter(|c| !old.codes.contains(c)).collect();
    old.codes.extend(more);

    font_from(&old, data, doc.version())
}

pub fn new_font(id: u16, data: &[u8], version: u8) -> Result<RawTag> {
    let face = ttf_parser::Face::parse(data, 0).map_err(|e| anyhow!("not a readable font: {e}"))?;
    let codes = (0x20..0x7f).chain(0xa0..0x180).filter(|c| char::from_u32(*c as u32).and_then(|c| face.glyph_index(c)).is_some()).collect();

    font_from(&FontData::blank(id, codes, face.is_bold(), face.is_italic()), data, version)
}

pub fn glyph_of(face: &ttf_parser::Face, code: u16, k: f64) -> (Glyph, bool) {
    let found = char::from_u32(code as u32).and_then(|c| face.glyph_index(c));
    let mut g = GlyphPen { pen: Pen::new(k, -1.0, false), last: (0.0, 0.0) };
    g.pen.change = Some(StyleChangeData { move_to: None, fill_style_0: None, fill_style_1: Some(1), line_style: None, new_styles: None });
    let wide = found.and_then(|f| face.glyph_hor_advance(f)).unwrap_or(0);
    if let Some(f) = found {
        face.outline_glyph(f, &mut g);
    }

    let size = g.pen.bounds();

    (Glyph { shape_records: g.pen.out, code, advance: (wide as f64 * k).round().min(65535.0) as u16, bounds: Some(size) }, found.is_some())
}

fn font_from(old: &FontData, data: &[u8], version: u8) -> Result<RawTag> {
    let face = ttf_parser::Face::parse(data, 0).map_err(|e| anyhow!("not a readable font: {e}"))?;
    let codes = &old.codes;
    let k = 20480.0 / face.units_per_em() as f64;
    let mut missing = Vec::new();
    let mut glyphs = Vec::with_capacity(codes.len());
    for code in codes {
        let (g, found) = glyph_of(&face, *code, k);
        let ch = char::from_u32(*code as u32);
        if !found && ch.is_some_and(|c| !c.is_whitespace()) {
            missing.extend(ch);
        }

        glyphs.push(g);
    }

    if missing.len() * 2 > codes.len() {
        bail!("that font has none of the characters this one needs, e.g. {}", missing.iter().take(12).collect::<String>());
    }

    let title = match old.name.is_empty() {
        true => face_name(&face),
        false => old.name.clone(),
    };
    let mut flags = FontFlag::HAS_WIDE_CODES | FontFlag::HAS_WIDE_OFFSETS | FontFlag::HAS_LAYOUT;
    flags.set(FontFlag::IS_BOLD, old.bold);
    flags.set(FontFlag::IS_ITALIC, old.italic);
    let scaled = |v: i16| (v.unsigned_abs() as f64 * k).round().min(65535.0) as u16;
    let layout = FontLayout { ascent: scaled(face.ascender()), descent: scaled(face.descender()), leading: (face.line_gap() as f64 * k).round().clamp(-32768.0, 32767.0) as i16, kerning: Vec::new() };
    let version = version.max(8);
    let tag = Font { version: 3, id: old.id, name: SwfStr::from_utf8_str(&title), language: Language::Unknown, layout: Some(layout), glyphs, flags };

    encode(&Tag::DefineFont2(Box::new(tag)), version)
}

pub fn text(doc: &Document, id: u16, new: &str) -> Result<RawTag> {
    let v = doc.version();
    match doc.parse_char(id) {
        Some(Tag::DefineEditText(t)) => {
            let raw = SwfStr::encoding_for_version(v).encode(new).0.into_owned();
            let next = t.with_initial_text(Some(SwfStr::from_bytes(&raw)));

            encode(&Tag::DefineEditText(Box::new(next)), v)
        }
        Some(Tag::DefineText(t)) => encode(&Tag::DefineText(Box::new(relabel(doc, *t, new)?)), v),
        Some(Tag::DefineText2(t)) => encode(&Tag::DefineText2(Box::new(relabel(doc, *t, new)?)), v),
        _ => bail!("character {id} is not a text"),
    }
}

fn relabel(doc: &Document, mut t: swf::Text, new: &str) -> Result<swf::Text> {
    let mut rows: Vec<TextRecord> = Vec::new();
    let mut now = TextRecord { font_id: None, color: None, x_offset: None, y_offset: None, height: None, glyphs: Vec::new() };
    for r in &t.records {
        let moved = r.y_offset.is_some() && r.y_offset != now.y_offset;
        now.font_id = r.font_id.or(now.font_id);
        now.color = r.color.or(now.color);
        now.height = r.height.or(now.height);
        now.x_offset = r.x_offset.or(now.x_offset);
        now.y_offset = r.y_offset.or(now.y_offset);
        if rows.is_empty() || moved {
            rows.push(now.clone());
        }
    }

    if rows.is_empty() && new.is_empty() {
        return Ok(t);
    }

    let used = t.records.iter().filter_map(|r| r.font_id).collect::<std::collections::BTreeSet<_>>();
    let fonts: BTreeMap<u16, FontData> = used.into_iter().filter_map(|f| FontData::load(doc, f).map(|d| (f, d))).collect();
    let known: Vec<(Option<swf::CharacterId>, GlyphEntry)> = t.records.iter().scan(None, |f, r| {
        *f = r.font_id.or(*f);

        Some(r.glyphs.iter().map(|g| (*f, g.clone())).collect::<Vec<_>>())
    }).flatten().collect();
    let gap = match rows.as_slice() {
        [a, b, ..] => b.y_offset.unwrap_or_default() - a.y_offset.unwrap_or_default(),
        [a] => a.height.unwrap_or(Twips::new(240)),
        [] => bail!("this text has no style to reuse"),
    };
    let mut out = Vec::new();
    let mut widest = Twips::ZERO;
    for (i, line) in new.lines().enumerate() {
        let mut rec = rows.get(i).or(rows.last()).cloned().unwrap_or_else(|| now.clone());
        if i >= rows.len() {
            rec.y_offset = Some(rec.y_offset.unwrap_or_default() + gap * (i + 1 - rows.len()) as i32);
        }

        let main = rec.font_id.ok_or_else(|| anyhow!("this text names no font"))?;
        let size = rec.height.unwrap_or(Twips::new(240)).get() as f64;
        let mut runs: Vec<TextRecord> = vec![rec.clone()];
        for code in line.encode_utf16() {
            let letter = char::from_u32(code as u32).unwrap_or('?');
            let near = runs.last().and_then(|r| r.font_id).unwrap_or(main);
            let pick = [main, near].iter().chain(fonts.keys()).find_map(|f| fonts.get(f).and_then(|d| d.index_of(code)).map(|i| (*f, i)));
            let (fid, idx) = match pick {
                Some(p) => p,
                None if letter.is_whitespace() => {
                    widen(&mut runs, (size * 0.28) as i32);
                    continue;
                }
                None => bail!("none of the fonts in this text has \"{letter}\". Replace the font with one that has it first"),
            };
            let font = &fonts[&fid];
            let seen = known.iter().find(|(f, g)| *f == Some(fid) && g.index as usize == idx).map(|(_, g)| g.advance);
            let wide = font.advances.get(idx).filter(|a| **a > 0.0).map(|a| (a / font.em * size).round() as i32);
            if fid != near {
                runs.push(TextRecord { font_id: Some(fid), color: None, x_offset: None, y_offset: None, height: rec.height, glyphs: Vec::new() });
            }

            if let Some(r) = runs.last_mut() {
                r.glyphs.push(GlyphEntry { index: idx as u32, advance: seen.or(wide).unwrap_or((size * 0.55) as i32) });
            }
        }

        let wide: i32 = runs.iter().flat_map(|r| &r.glyphs).map(|g| g.advance).sum();
        widest = widest.max(rec.x_offset.unwrap_or_default() + Twips::new(wide));
        out.extend(runs.into_iter().flat_map(cut));
    }

    let grow = t.bounds.x_min + widest;
    t.bounds.x_max = t.bounds.x_max.max(grow);
    if let Some(y) = out.iter().rev().find_map(|r: &TextRecord| r.y_offset) {
        t.bounds.y_max = t.bounds.y_max.max(t.bounds.y_min + y + gap / 4);
    }

    t.records = out;

    Ok(t)
}

fn widen(runs: &mut [TextRecord], by: i32) {
    let last = runs.iter_mut().rev().find_map(|r| r.glyphs.last_mut());
    match last {
        Some(g) => g.advance += by,
        None => runs[0].x_offset = Some(runs[0].x_offset.unwrap_or_default() + Twips::new(by)),
    }
}

fn cut(rec: TextRecord) -> Vec<TextRecord> {
    let mut out: Vec<TextRecord> = rec.glyphs.chunks(255).map(|c| TextRecord { glyphs: c.to_vec(), font_id: None, color: None, x_offset: None, y_offset: None, height: None }).collect();
    if let Some(first) = out.first_mut() {
        *first = TextRecord { glyphs: std::mem::take(&mut first.glyphs), ..rec };
    }

    out
}

pub fn picture_shape(doc: &mut Document, id: u16, data: &[u8]) -> Result<()> {
    let v = doc.version();
    let bounds = match doc.parse_char(id) {
        Some(Tag::DefineShape(s)) => s.shape_bounds.clone(),
        _ => bail!("character {id} is not a shape"),
    };
    let pic = doc.free_id()?;
    let at = doc.chars[&id].tag;
    let tag = encode(&bitmap_shape(id, pic, size_of(data)?, bounds), v)?;
    doc.insert_tag(None, at, image(pic, data, v)?);

    doc.swap_char(id, tag)
}

pub fn pixels(w: u32, h: u32) -> Rectangle<Twips> {
    Rectangle { x_min: Twips::ZERO, x_max: Twips::from_pixels(w as f64), y_min: Twips::ZERO, y_max: Twips::from_pixels(h as f64) }
}

pub fn bitmap_shape(id: u16, pic: u16, (w, h): (u32, u32), bounds: Rectangle<Twips>) -> Tag<'static> {
    let wide = (bounds.x_max - bounds.x_min).get().max(20) as f64;
    let tall = (bounds.y_max - bounds.y_min).get().max(20) as f64;
    let fill = FillStyle::Bitmap {
        id: pic,
        matrix: Matrix { a: Fixed16::from_f64(wide / w as f64), b: Fixed16::ZERO, c: Fixed16::ZERO, d: Fixed16::from_f64(tall / h as f64), tx: bounds.x_min, ty: bounds.y_min },
        is_smoothed: true,
        is_repeating: false,
    };
    let mut pen = Pen::new(1.0, 1.0, false);
    pen.change = Some(StyleChangeData { move_to: None, fill_style_0: None, fill_style_1: Some(1), line_style: None, new_styles: None });
    let (x0, y0, x1, y1) = (bounds.x_min.get() as f64, bounds.y_min.get() as f64, bounds.x_min.get() as f64 + wide, bounds.y_min.get() as f64 + tall);
    pen.to(x0, y0);
    pen.line(x1, y0);
    pen.line(x1, y1);
    pen.line(x0, y1);
    pen.shut();
    let shape = Shape { version: 3, id, shape_bounds: bounds.clone(), edge_bounds: bounds, flags: ShapeFlag::empty(), styles: ShapeStyles { fill_styles: vec![fill], line_styles: vec![] }, shape: pen.out };

    Tag::DefineShape(Box::new(shape))
}

fn color(c: usvg::Color, o: f32) -> Color {
    Color { r: c.red, g: c.green, b: c.blue, a: (o * 255.0).round() as u8 }
}

fn trim(stops: &[usvg::Stop]) -> Vec<&usvg::Stop> {
    let mut out: Vec<&usvg::Stop> = stops.iter().collect();
    while out.len() > 15 {
        let loss = |i: usize| {
            let [a, b, c] = [out[i - 1], out[i], out[i + 1]].map(|s| (s.offset().get(), [s.color().red, s.color().green, s.color().blue].map(|v| v as f32 / 255.0), s.opacity().get()));
            let wide = c.0 - a.0;
            let t = if wide > 0.0 { (b.0 - a.0) / wide } else { 0.0 };
            let off = |a: f32, b: f32, c: f32| (a + (c - a) * t - b).abs();

            wide * ((0..3).map(|k| off(a.1[k], b.1[k], c.1[k])).sum::<f32>() + off(a.2, b.2, c.2))
        };
        let least = (1..out.len() - 1).min_by(|a, b| loss(*a).total_cmp(&loss(*b))).unwrap_or(1);
        out.remove(least);
    }

    out
}

fn gradient(g: &usvg::BaseGradient, m: Matrix, o: f32) -> Gradient {
    let spread = match g.spread_method() {
        usvg::SpreadMethod::Pad => GradientSpread::Pad,
        usvg::SpreadMethod::Reflect => GradientSpread::Reflect,
        usvg::SpreadMethod::Repeat => GradientSpread::Repeat,
    };
    let records = trim(g.stops()).into_iter().map(|s| GradientRecord { ratio: (s.offset().get() * 255.0).round() as u8, color: color(s.color(), s.opacity().get() * o) }).collect();

    Gradient { matrix: m, spread, interpolation: GradientInterpolation::Rgb, records }
}

fn swf_matrix(t: usvg::Transform) -> Matrix {
    let f = |v: f32| Fixed16::from_f64(v as f64);

    Matrix { a: f(t.sx), b: f(t.ky), c: f(t.kx), d: f(t.sy), tx: Twips::new(t.tx.round() as i32), ty: Twips::new(t.ty.round() as i32) }
}

struct Pictures<'a> {
    doc: &'a Document,
    id: u16,
    old: Vec<(u16, bool)>,
    new: Vec<(u16, Vec<u8>)>,
}

impl Pictures<'_> {
    fn of(doc: &Document, id: u16) -> Pictures<'_> {
        let mut old = Vec::new();
        let mut add = |s: &ShapeStyles| {
            for f in s.fill_styles.iter().chain(s.line_styles.iter().map(|l| l.fill_style())) {
                if let FillStyle::Bitmap { id, is_repeating, .. } = f {
                    old.push((*id, *is_repeating));
                }
            }
        };
        if let Some(Tag::DefineShape(s)) = doc.parse_char(id) {
            add(&s.styles);
            for r in &s.shape {
                if let ShapeRecord::StyleChange(c) = r {
                    c.new_styles.iter().for_each(&mut add);
                }
            }
        }

        Pictures { doc, id, old, new: Vec::new() }
    }

    fn find(&mut self, data: &[u8]) -> Option<(u16, Option<bool>)> {
        let same = |id: u16| svg::picture(self.doc, id).is_some_and(|(_, d)| d == data);
        if let Some(i) = self.old.iter().position(|(id, _)| same(*id)) {
            return Some((self.old[i].0, Some(self.old[i].1)));
        }

        if let Some((id, _)) = self.new.iter().find(|(_, d)| d == data) {
            return Some((*id, None));
        }

        size_of(data).ok()?;
        let free = |id: &u16| *id != self.id && !self.doc.chars.contains_key(id) && self.new.iter().all(|(n, _)| n != id);
        let id = (1..u16::MAX).find(free)?;
        self.new.push((id, data.to_vec()));

        Some((id, None))
    }

    fn load(&mut self, pic: &usvg::Image, o: f32) -> Option<(u16, Option<bool>)> {
        let data = match pic.kind() {
            usvg::ImageKind::JPEG(d) | usvg::ImageKind::PNG(d) | usvg::ImageKind::GIF(d) | usvg::ImageKind::WEBP(d) => d,
            usvg::ImageKind::SVG(_) => return None,
        };

        match o < 1.0 {
            true => self.find(&faded(data, o)?),
            false => self.find(data),
        }
    }

    fn fill(&mut self, p: &usvg::Pattern, o: f32, at: usvg::Transform, area: usvg::Rect) -> Option<FillStyle> {
        let (pic, inner) = picture_in(p.root(), p.root().transform())?;
        let place = inner.post_concat(p.transform());
        let used = area.transform(place.invert()?)?;
        let past = used.left() < -0.5 || used.top() < -0.5 || used.right() > pic.size().width() + 0.5 || used.bottom() > pic.size().height() + 0.5;
        let (id, repeats) = self.load(pic, o)?;

        Some(FillStyle::Bitmap { id, matrix: swf_matrix(place.post_concat(at)), is_smoothed: smooth(pic), is_repeating: repeats.unwrap_or(past) })
    }

    fn placed(&mut self, pic: &usvg::Image, o: f32, fit: usvg::Transform) -> Option<Layer> {
        let at = pic.abs_transform().post_concat(fit);
        let (id, _) = self.load(pic, o)?;
        let path = PathBuilder::from_rect(pic.bounding_box()).transform(at)?;
        let fill = FillStyle::Bitmap { id, matrix: swf_matrix(at), is_smoothed: smooth(pic), is_repeating: false };

        Some(Layer { path, fill: Some(fill), line: None, evenodd: false })
    }

    fn dim(&mut self, id: u16, o: f32) -> Option<u16> {
        let data = match self.new.iter().find(|(n, _)| *n == id) {
            Some((_, d)) => d.clone(),
            None => svg::picture(self.doc, id)?.1,
        };

        self.find(&faded(&data, o)?).map(|(id, _)| id)
    }
}

fn smooth(pic: &usvg::Image) -> bool {
    !matches!(pic.rendering_mode(), usvg::ImageRendering::OptimizeSpeed | usvg::ImageRendering::CrispEdges | usvg::ImageRendering::Pixelated)
}

fn faded(data: &[u8], o: f32) -> Option<Vec<u8>> {
    let mut pic = image::load_from_memory(data).ok()?.into_rgba8();
    pic.pixels_mut().for_each(|p| p[3] = (p[3] as f32 * o).round() as u8);
    let mut out = std::io::Cursor::new(Vec::new());
    pic.write_to(&mut out, image::ImageFormat::Png).ok()?;

    Some(out.into_inner())
}

fn picture_in(g: &usvg::Group, at: usvg::Transform) -> Option<(&usvg::Image, usvg::Transform)> {
    g.children().iter().find_map(|n| match n {
        usvg::Node::Group(g) => picture_in(g, at.pre_concat(g.transform())),
        usvg::Node::Image(i) => Some((&**i, at)),
        _ => None,
    })
}

fn paint(p: &usvg::Paint, o: f32, at: usvg::Transform, area: usvg::Rect, pics: &mut Pictures) -> FillStyle {
    match p {
        usvg::Paint::Color(c) => FillStyle::Color(color(*c, o)),
        usvg::Paint::LinearGradient(g) => {
            let (dx, dy) = (g.x2() - g.x1(), g.y2() - g.y1());
            let k = 1.0 / 32768.0;
            let unit = usvg::Transform::from_row(dx * k, dy * k, -dy * k, dx * k, (g.x1() + g.x2()) / 2.0, (g.y1() + g.y2()) / 2.0);

            FillStyle::LinearGradient(gradient(g, swf_matrix(unit.post_concat(g.transform()).post_concat(at)), o))
        }
        usvg::Paint::RadialGradient(g) => {
            let k = g.r().get() / 16384.0;
            let unit = usvg::Transform::from_row(k, 0.0, 0.0, k, g.cx(), g.cy());
            let made = gradient(g, swf_matrix(unit.post_concat(g.transform()).post_concat(at)), o);
            let shift = (g.fx() - g.cx()) / g.r().get();

            match shift.abs() > 0.01 {
                true => FillStyle::FocalGradient { gradient: made, focal_point: Fixed8::from_f32(shift) },
                false => FillStyle::RadialGradient(made),
            }
        }
        usvg::Paint::Pattern(p) => pics.fill(p, o, at, area).unwrap_or(FillStyle::Color(Color { r: 128, g: 128, b: 128, a: (o * 255.0) as u8 })),
    }
}

#[derive(Clone)]
struct Layer {
    path: Path,
    fill: Option<FillStyle>,
    line: Option<LineStyle>,
    evenodd: bool,
}

fn outline(path: &Path, line: &LineStyle) -> Option<Path> {
    let (join, limit) = match line.join_style() {
        LineJoinStyle::Round => (LineJoin::Round, 4.0),
        LineJoinStyle::Bevel => (LineJoin::Bevel, 4.0),
        LineJoinStyle::Miter(n) => (LineJoin::Miter, n.to_f32()),
    };
    let cap = match line.start_cap() {
        LineCapStyle::None => LineCap::Butt,
        LineCapStyle::Round => LineCap::Round,
        LineCapStyle::Square => LineCap::Square,
    };

    path.stroke(&Stroke { width: line.width().get() as f32, miter_limit: limit, line_cap: cap, line_join: join, dash: None }, 1.0)
}

fn dashes(path: &Path, s: &usvg::Stroke, size: f32) -> Option<StrokeDash> {
    let mut list = s.dasharray()?.to_vec();
    let least = match s.linecap() {
        usvg::LineCap::Square => 2.0 / size,
        _ => 0.0,
    };
    for pair in list.chunks_exact_mut(2) {
        let grow = (least - pair[0]).max(0.0).min(pair[1]);
        pair[0] += grow;
        pair[1] -= grow;
    }

    let (gaps, turn) = (list.iter().skip(1).step_by(2).sum::<f32>(), list.iter().sum::<f32>());
    let length = path.points().windows(2).map(|w| w[0].distance(w[1])).sum::<f32>();
    let count = length / turn * list.len() as f32 / 2.0;
    if gaps <= 0.0 || turn * size < 2.0 || count > 500_000.0 {
        return None;
    }

    StrokeDash::new(list, s.dashoffset())
}

fn pieces(path: &Path) -> Vec<Path> {
    let mut parts = Vec::new();
    let all: Vec<_> = path.segments().collect();
    for part in all.chunk_by(|_, next| !matches!(next, PathSegment::MoveTo(_))) {
        let mut b = PathBuilder::new();
        for s in part {
            match *s {
                PathSegment::MoveTo(a) => b.move_to(a.x, a.y),
                PathSegment::LineTo(a) => b.line_to(a.x, a.y),
                PathSegment::QuadTo(a, c) => b.quad_to(a.x, a.y, c.x, c.y),
                PathSegment::CubicTo(a, c, d) => b.cubic_to(a.x, a.y, c.x, c.y, d.x, d.y),
                PathSegment::Close => b.close(),
            }
        }

        parts.extend(b.finish());
    }

    parts
}

fn speck(p: &Path, line: &LineStyle) -> bool {
    let least = match line.start_cap() {
        LineCapStyle::None => 0.0,
        LineCapStyle::Round => 1.0,
        LineCapStyle::Square => 20.0,
    };

    p.bounds().width().max(p.bounds().height()) < least
}

fn stroked(path: Path, line: LineStyle) -> Option<Layer> {
    let parts = pieces(&path);
    if line.start_cap() == LineCapStyle::Square && parts.iter().any(|p| speck(p, &line)) {
        return Some(Layer { path: outline(&path, &line)?, fill: Some(line.fill_style().clone()), line: None, evenodd: false });
    }

    let mut out = PathBuilder::new();
    for p in &parts {
        match speck(p, &line) {
            true => {
                let a = p.points()[0];
                out.move_to(a.x, a.y);
                out.line_to(a.x + 1.0, a.y);
            }
            false => out.push_path(p),
        }
    }

    Some(Layer { path: out.finish()?, fill: None, line: Some(line), evenodd: false })
}

fn inked(l: &Layer) -> Vec<(Area, FillStyle)> {
    let fill = l.fill.as_ref().map(|f| (Area { path: l.path.clone(), evenodd: l.evenodd }, f.clone()));
    let line = l.line.as_ref().and_then(|s| Some((Area { path: outline(&l.path, s)?, evenodd: false }, s.fill_style().clone())));

    fill.into_iter().chain(line).collect()
}

fn evened(l: Layer) -> Vec<Layer> {
    let path = match l.fill.is_some() && !l.evenodd {
        true => clip::solid(&l.path),
        false => None,
    };
    let Some(path) = path else { return vec![l] };
    let line = l.line.is_some().then(|| Layer { fill: None, ..l.clone() });

    [Layer { path, line: None, evenodd: true, ..l }].into_iter().chain(line).collect()
}

fn within(l: Layer, r: &Region) -> Vec<Layer> {
    let parts = inked(&l);
    let Some((widest, _)) = parts.last() else { return Vec::new() };
    match r.fit(&widest.path) {
        Fit::Inside => vec![l],
        Fit::Outside => Vec::new(),
        Fit::Across => parts.iter().filter_map(|(a, f)| {
            let a = match r.fit(&a.path) {
                Fit::Inside => a.clone(),
                Fit::Outside => return None,
                Fit::Across => combine(&[a, &r.area], |i| i[0] && i[1])?,
            };

            Some(Layer { path: a.path, fill: Some(f.clone()), line: None, evenodd: a.evenodd })
        }).collect(),
    }
}

#[derive(Clone, PartialEq)]
struct Light {
    fade: Option<FillStyle>,
    at: Vec<f32>,
}

fn records(f: &mut FillStyle) -> Option<&mut Vec<GradientRecord>> {
    match f {
        FillStyle::LinearGradient(g) | FillStyle::RadialGradient(g) | FillStyle::FocalGradient { gradient: g, .. } => Some(&mut g.records),
        _ => None,
    }
}

impl Light {
    fn over(&self, fill: &FillStyle, alpha: bool) -> Light {
        let see = |c: Color| match alpha {
            true => (c.a as f32 / 255.0, 1.0),
            false => (c.a as f32 / 255.0, (0.2125 * c.r as f32 + 0.7154 * c.g as f32 + 0.0721 * c.b as f32) / 255.0),
        };
        let mix = |under: f32, (a, light): (f32, f32)| under * (1.0 - a) + a * light;
        let mut fade = fill.clone();
        if let Some(list) = records(&mut fade) {
            let under = if self.fade.is_none() { self.at[0] } else { 0.0 };
            let at = list.iter().map(|r| mix(under, see(r.color))).collect();

            return Light { fade: Some(fade), at };
        }

        let top = match fill {
            FillStyle::Color(c) => see(*c),
            _ => (1.0, 1.0),
        };
        match top.0 >= 1.0 {
            true => Light { fade: None, at: vec![top.1] },
            false => Light { fade: self.fade.clone(), at: self.at.iter().map(|v| mix(*v, top)).collect() },
        }
    }

    fn on(&self, fill: FillStyle, pics: &mut Pictures) -> FillStyle {
        let by = |c: Color, v: f32| Color { a: (c.a as f32 * v).round() as u8, ..c };
        if let (FillStyle::Color(c), Some(fade)) = (&fill, &self.fade) {
            let mut out = fade.clone();
            records(&mut out).into_iter().flatten().zip(&self.at).for_each(|(r, v)| r.color = by(*c, *v));

            return out;
        }

        let v = self.at.iter().sum::<f32>() / self.at.len() as f32;
        let mut out = fill;
        match &mut out {
            _ if v > 0.998 => {}
            FillStyle::Color(c) => *c = by(*c, v),
            FillStyle::Bitmap { id, .. } => *id = pics.dim(*id, v).unwrap_or(*id),
            other => records(other).into_iter().flatten().for_each(|r| r.color = by(r.color, v)),
        }

        out
    }
}

fn whitens(g: &usvg::Group) -> bool {
    use usvg::filter::{ColorMatrixKind, Kind};
    let white = |m: &[f32]| m[..15].chunks(5).all(|r| r[..4].iter().all(|v| *v == 0.0) && r[4] >= 1.0) && m[15..] == [0.0, 0.0, 0.0, 1.0, 0.0];

    g.filters().iter().any(|f| match f.primitives() {
        [p] => matches!(p.kind(), Kind::ColorMatrix(c) if matches!(c.kind(), ColorMatrixKind::Matrix(m) if white(m))),
        _ => false,
    })
}

fn lights(m: &usvg::Mask, at: usvg::Transform, pics: &mut Pictures) -> Vec<(Region, Light)> {
    let mut list = Vec::new();
    layers(m.root(), 1.0, at, pics, &mut list);
    let alpha = m.kind() == usvg::MaskType::Alpha || matches!(m.root().children(), [usvg::Node::Group(g)] if whitens(g));
    let dark = Light { fade: None, at: vec![0.0] };
    let mut spots: Vec<(Area, Light)> = Vec::new();
    for (area, fill) in list.iter().flat_map(inked) {
        let mut next: Vec<(Area, Light)> = Vec::new();
        let mut add = |a: Option<Area>, l: Light| {
            let Some(a) = a.filter(|_| l.at.iter().any(|v| *v > 0.002)) else { return };
            match next.iter_mut().find(|n| n.1 == l) {
                Some(n) => n.0 = combine(&[&n.0, &a], |i| i[0] || i[1]).unwrap_or(a),
                None => next.push((a, l)),
            }
        };
        let mut rest = Some(area.clone());
        for (a, l) in &spots {
            add(combine(&[a, &area], |i| i[0] && !i[1]), l.clone());
            add(combine(&[a, &area], |i| i[0] && i[1]), l.over(&fill, alpha));
            rest = rest.and_then(|r| combine(&[&r, a], |i| i[0] && !i[1]));
        }
        add(rest, dark.over(&fill, alpha));
        spots = next;
    }

    let Some(path) = PathBuilder::from_rect(m.rect().to_rect()).transform(at) else { return Vec::new() };
    let frame = Region::new(Area { path, evenodd: false });

    spots.into_iter().filter_map(|(a, l)| {
        let a = match frame.fit(&a.path) {
            Fit::Inside => a,
            Fit::Outside => return None,
            Fit::Across => combine(&[&a, &frame.area], |i| i[0] && i[1])?,
        };

        Some((Region::new(a), l))
    }).collect()
}

fn limited(g: &usvg::Group, mut list: Vec<Layer>, fit: usvg::Transform, pics: &mut Pictures) -> Vec<Layer> {
    let at = g.abs_transform().post_concat(fit);
    let mut spare = Pictures { doc: pics.doc, id: pics.id, old: Vec::new(), new: Vec::new() };
    let (mut clip, mut mask) = (g.clip_path(), g.mask());
    while let Some(c) = clip {
        let mut shapes = Vec::new();
        layers(c.root(), 1.0, c.transform().post_concat(at), &mut spare, &mut shapes);
        let areas: Vec<Area> = shapes.into_iter().map(|l| Area { path: l.path, evenodd: l.evenodd }).collect();
        let whole = combine(&areas.iter().collect::<Vec<_>>(), |i| i.contains(&true)).map(Region::new);
        list = whole.map_or(Vec::new(), |r| list.into_iter().flat_map(|l| within(l, &r)).collect());
        clip = c.clip_path();
    }

    while let Some(m) = mask {
        let spots = lights(m, at, &mut spare);
        let mut next = Vec::new();
        for l in &list {
            for (r, light) in &spots {
                next.extend(within(l.clone(), r).into_iter().map(|mut l| {
                    l.fill = l.fill.map(|f| light.on(f, pics));
                    l.line = l.line.map(|s| {
                        let f = light.on(s.fill_style().clone(), pics);

                        s.with_fill_style(f)
                    });

                    l
                }));
            }
        }
        list = next;
        mask = m.mask();
    }

    list
}

fn layers(g: &usvg::Group, o: f32, fit: usvg::Transform, pics: &mut Pictures, out: &mut Vec<Layer>) {
    let o = o * g.opacity().get();
    let from = out.len();
    for n in g.children() {
        let p = match n {
            usvg::Node::Group(g) => {
                layers(g, o, fit, pics, out);
                continue;
            }
            usvg::Node::Image(i) if i.is_visible() => {
                match i.kind() {
                    usvg::ImageKind::SVG(t) => layers(t.root(), o, i.abs_transform().post_concat(fit), pics, out),
                    _ => out.extend(pics.placed(i, o, fit)),
                }
                continue;
            }
            usvg::Node::Path(p) if p.is_visible() => p,
            _ => continue,
        };
        let at = p.abs_transform().post_concat(fit);
        let path = match p.data().clone().transform(at) {
            Some(d) => d,
            None => continue,
        };
        let fill = p.fill().map(|f| paint(f.paint(), f.opacity().get() * o, at, p.bounding_box(), pics));
        let size = (at.sx * at.sy - at.kx * at.ky).abs().sqrt();
        let line = p.stroke().map(|s| {
            let cap = match s.linecap() {
                usvg::LineCap::Butt => LineCapStyle::None,
                usvg::LineCap::Round => LineCapStyle::Round,
                usvg::LineCap::Square => LineCapStyle::Square,
            };
            let join = match s.linejoin() {
                usvg::LineJoin::Round => LineJoinStyle::Round,
                usvg::LineJoin::Bevel => LineJoinStyle::Bevel,
                _ => LineJoinStyle::Miter(Fixed8::from_f32(s.miterlimit().get().min(100.0))),
            };
            let base = LineStyle::new().with_width(Twips::new((s.width().get() * size).round().max(1.0) as i32)).with_start_cap(cap).with_end_cap(cap).with_join_style(join);

            match paint(s.paint(), s.opacity().get() * o, at, p.stroke_bounding_box(), pics) {
                FillStyle::Color(c) => base.with_color(c),
                other => base.with_fill_style(other),
            }
        });
        let evenodd = p.fill().is_some_and(|f| f.rule() == usvg::FillRule::EvenOdd);
        let cuts = p.stroke().and_then(|s| dashes(p.data(), s, size));
        let dots = line.as_ref().is_some_and(|l| l.start_cap() != LineCapStyle::None && pieces(&path).iter().any(|p| speck(p, l)));
        if cuts.is_none() && !dots {
            out.push(Layer { path, fill, line, evenodd });
            continue;
        }

        if fill.is_some() {
            out.push(Layer { path: path.clone(), fill, line: None, evenodd });
        }

        let path = match cuts {
            Some(cuts) => p.data().dash(&cuts, size * 4.0).and_then(|d| d.transform(at)),
            None => Some(path),
        };
        out.extend(path.zip(line).and_then(|(path, line)| stroked(path, line)));
    }

    if g.clip_path().is_some() || g.mask().is_some() {
        let list = out.split_off(from);
        out.extend(limited(g, list, fit, pics));
    }
}

pub fn trace(pen: &mut Pen, path: &Path) {
    let mut last = (0.0, 0.0);
    let mut first = (0.0, 0.0);
    let p = |q: usvg::tiny_skia_path::Point| (q.x as f64, q.y as f64);
    for s in path.segments() {
        match s {
            PathSegment::MoveTo(a) => {
                pen.to(a.x as f64, a.y as f64);
                last = p(a);
                first = last;
            }
            PathSegment::LineTo(a) => {
                pen.line(a.x as f64, a.y as f64);
                last = p(a);
            }
            PathSegment::QuadTo(c, a) => {
                pen.quad(c.x as f64, c.y as f64, a.x as f64, a.y as f64);
                last = p(a);
            }
            PathSegment::CubicTo(b, c, a) => {
                pen.cubic(last, p(b), p(c), p(a));
                last = p(a);
            }
            PathSegment::Close => {
                pen.line(first.0, first.1);
                last = first;
            }
        }
    }

    pen.shut();
}

pub fn svg(doc: &Document, id: u16, text: &str) -> Result<Vec<RawTag>> {
    let bounds = match doc.parse_char(id) {
        Some(Tag::DefineShape(s)) => s.shape_bounds.clone(),
        _ => bail!("character {id} is not a shape"),
    };

    svg_in(doc, id, Some(bounds), text)
}

pub fn svg_in(doc: &Document, id: u16, bounds: Option<Rectangle<Twips>>, text: &str) -> Result<Vec<RawTag>> {
    let version = doc.version();
    let tree = usvg::Tree::from_str(text, &usvg::Options::default()).map_err(|e| anyhow!("not a readable SVG: {e}"))?;
    let size = tree.size();
    let bounds = bounds.unwrap_or_else(|| pixels(size.width().ceil() as u32, size.height().ceil() as u32));
    let wide = (bounds.x_max - bounds.x_min).get().max(20) as f32;
    let tall = (bounds.y_max - bounds.y_min).get().max(20) as f32;
    let k = (wide / size.width()).min(tall / size.height());
    let fit = usvg::Transform::from_row(k, 0.0, 0.0, k, bounds.x_min.get() as f32 + (wide - size.width() * k) / 2.0, bounds.y_min.get() as f32 + (tall - size.height() * k) / 2.0);
    let mut list = Vec::new();
    let mut pics = Pictures::of(doc, id);
    layers(tree.root(), 1.0, fit, &mut pics, &mut list);
    if list.is_empty() {
        bail!("there are no paths in that SVG");
    }

    let nonzero = version >= 10 && list.iter().all(|l| !l.evenodd);
    if !nonzero {
        list = list.into_iter().flat_map(evened).collect();
    }

    let mut pen = Pen::new(1.0, 1.0, false);
    let mut first = None;
    for l in &list {
        let styles = ShapeStyles { fill_styles: l.fill.iter().cloned().collect(), line_styles: l.line.iter().cloned().collect() };
        match first {
            None => first = Some(styles),
            Some(_) => pen.out.push(ShapeRecord::StyleChange(Box::new(StyleChangeData { move_to: None, fill_style_0: None, fill_style_1: None, line_style: None, new_styles: Some(styles) }))),
        }

        pen.lines = l.fill.is_none();
        pen.inked = l.line.is_some();
        pen.start = pen.at;
        pen.change = Some(StyleChangeData { fill_style_1: Some(l.fill.is_some() as u32), ..restyle(l.line.is_some() as u32) });
        trace(&mut pen, &l.path);
    }

    let mut flags = ShapeFlag::HAS_SCALING_STROKES;
    flags.set(ShapeFlag::NON_ZERO_WINDING_RULE, nonzero);
    let edges = pen.bounds();
    let widest = list.iter().filter_map(|l| l.line.as_ref()).map(|l| l.width().get()).max().unwrap_or(0) / 2 + 1;
    let pad = Twips::new(widest);
    let outer = Rectangle { x_min: edges.x_min - pad, x_max: edges.x_max + pad, y_min: edges.y_min - pad, y_max: edges.y_max + pad };
    let shape = Shape { version: 4, id, shape_bounds: outer, edge_bounds: edges, flags, styles: first.unwrap_or(ShapeStyles { fill_styles: vec![], line_styles: vec![] }), shape: pen.out };

    let used = |id: u16| list.iter().flat_map(|l| l.fill.iter().chain(l.line.iter().map(|s| s.fill_style()))).any(|f| matches!(f, FillStyle::Bitmap { id: n, .. } if *n == id));
    let mut out = pics.new.iter().filter(|(id, _)| used(*id)).map(|(id, data)| image(*id, data, version)).collect::<Result<Vec<_>>>()?;
    out.push(encode(&Tag::DefineShape(Box::new(shape)), version.max(8))?);

    Ok(out)
}
