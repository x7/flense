use crate::font::FontData;
use crate::shape::{Seg, bounds};

const EM: f64 = 2048.0;

struct Glyph {
    data: Vec<u8>,
    advance: u16,
    left: i16,
    points: u16,
    contours: u16,
    bbox: [i16; 4],
}

fn put<const N: usize>(out: &mut Vec<u8>, b: [u8; N]) {
    out.extend(b);
}

fn shrink(v: f64) -> i16 {
    v.round().clamp(-32768.0, 32767.0) as i16
}

fn outline(segs: &[Seg], k: f64) -> Vec<Vec<(i16, i16, bool)>> {
    let pt = |x: i32, y: i32, on: bool| (shrink(x as f64 * k), shrink(-y as f64 * k), on);
    let mut out: Vec<Vec<(i16, i16, bool)>> = Vec::new();
    for s in segs {
        match *s {
            Seg::Move(x, y) => out.push(vec![pt(x, y, true)]),
            Seg::Line(x, y) => out.last_mut().into_iter().for_each(|c| c.push(pt(x, y, true))),
            Seg::Quad(cx, cy, x, y) => out.last_mut().into_iter().for_each(|c| c.extend([pt(cx, cy, false), pt(x, y, true)])),
        }
    }

    for c in &mut out {
        if c.len() > 1 && c.first() == c.last() {
            c.pop();
        }
    }

    out.retain(|c| c.len() > 2);

    out
}

fn build(segs: &[Seg], k: f64, advance: f64) -> Glyph {
    let contours = outline(segs, k);
    let b = bounds(segs);
    let wide = match advance > 0.0 {
        true => advance,
        false => b.x1.max(0.0) * 20.0 * k,
    };
    let mut g = Glyph { data: Vec::new(), advance: wide.round().clamp(0.0, 65535.0) as u16, left: 0, points: 0, contours: contours.len() as u16, bbox: [0; 4] };
    if contours.is_empty() {
        return g;
    }

    let all: Vec<(i16, i16, bool)> = contours.iter().flatten().copied().collect();
    let edge = |f: &dyn Fn(&(i16, i16, bool)) -> i16, top: bool| match top {
        true => all.iter().map(f).max().unwrap_or(0),
        false => all.iter().map(f).min().unwrap_or(0),
    };
    g.bbox = [edge(&|p| p.0, false), edge(&|p| p.1, false), edge(&|p| p.0, true), edge(&|p| p.1, true)];
    g.left = g.bbox[0];
    g.points = all.len() as u16;
    put(&mut g.data, (contours.len() as i16).to_be_bytes());
    g.bbox.iter().for_each(|v| g.data.extend(v.to_be_bytes()));
    let mut end = -1i32;
    for c in &contours {
        end += c.len() as i32;
        put(&mut g.data, (end as u16).to_be_bytes());
    }

    put(&mut g.data, [0, 0]);
    g.data.extend(all.iter().map(|p| p.2 as u8));
    for axis in 0..2 {
        let mut last = 0i16;
        for p in &all {
            let v = [p.0, p.1][axis];
            put(&mut g.data, v.wrapping_sub(last).to_be_bytes());
            last = v;
        }
    }

    while !g.data.len().is_multiple_of(4) {
        g.data.push(0);
    }

    g
}

fn cmap(codes: &[(u16, u16)]) -> Vec<u8> {
    let mut runs: Vec<(u16, u16, u16)> = Vec::new();
    for &(c, g) in codes {
        match runs.last_mut() {
            Some((a, b, first)) if *b != u16::MAX && *b + 1 == c && *first + (c - *a) == g => *b = c,
            _ => runs.push((c, c, g)),
        }
    }

    runs.push((0xffff, 0xffff, 0));
    let n = runs.len() as u16;
    let top = 1u16 << (15 - n.leading_zeros() as u16);
    let mut t = Vec::new();
    for v in [0u16, 1, 3, 1, 0, 12, 4, 16 + n * 8, 0, n * 2, top * 2, top.trailing_zeros() as u16, (n - top) * 2] {
        put(&mut t, v.to_be_bytes());
    }

    runs.iter().for_each(|r| t.extend(r.1.to_be_bytes()));
    put(&mut t, [0, 0]);
    runs.iter().for_each(|r| t.extend(r.0.to_be_bytes()));
    for r in &runs {
        let delta = match r.0 {
            0xffff => 1,
            _ => r.2.wrapping_sub(r.0),
        };
        put(&mut t, delta.to_be_bytes());
    }

    runs.iter().for_each(|_| t.extend([0, 0]));

    t
}

fn names(font: &FontData) -> Vec<u8> {
    let family = match font.name.is_empty() {
        true => format!("Font {}", font.id),
        false => font.name.clone(),
    };
    let style = match (font.bold, font.italic) {
        (true, true) => "Bold Italic",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (false, false) => "Regular",
    };
    let full = format!("{family} {style}");
    let post: String = full.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let list = [(1u16, family), (2, style.to_string()), (3, full.clone()), (4, full), (5, "Version 1.0".into()), (6, post)];
    let mut head = Vec::new();
    let mut text: Vec<u8> = Vec::new();
    put(&mut head, [0, 0]);
    put(&mut head, (list.len() as u16).to_be_bytes());
    put(&mut head, (6 + list.len() as u16 * 12).to_be_bytes());
    for (id, s) in &list {
        let raw: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for v in [3, 1, 0x409, *id, raw.len() as u16, text.len() as u16] {
            put(&mut head, v.to_be_bytes());
        }

        text.extend(raw);
    }

    head.extend(text);

    head
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, c| {
        let mut w = [0; 4];
        w[..c.len()].copy_from_slice(c);

        sum.wrapping_add(u32::from_be_bytes(w))
    })
}

pub fn write(font: &FontData) -> Vec<u8> {
    let k = EM / font.em;
    let mut glyphs = vec![build(&[], k, EM / 2.0)];
    glyphs.extend(font.glyphs.iter().enumerate().map(|(i, g)| build(g, k, font.advances.get(i).map(|a| a * k).unwrap_or(0.0))));
    let mut codes: Vec<(u16, u16)> = font.codes.iter().enumerate().map(|(i, c)| (*c, i as u16 + 1)).filter(|(c, _)| *c != 0xffff).collect();
    codes.sort();
    codes.dedup_by_key(|c| c.0);

    let side = |i: usize, top: bool| {
        let all = glyphs.iter().filter(|g| g.points > 0).map(|g| g.bbox[i]);
        match top {
            true => all.max(),
            false => all.min(),
        }
        .unwrap_or(0)
    };
    let bbox = [side(0, false), side(1, false), side(2, true), side(3, true)];
    let up = match font.has_layout {
        true => shrink(font.ascent * k),
        false => bbox[3],
    };
    let down = match font.has_layout {
        true => shrink(font.descent * k),
        false => -bbox[1],
    };
    let most = |f: &dyn Fn(&Glyph) -> u16| glyphs.iter().map(f).max().unwrap_or(0);
    let widest = most(&|g| g.advance);
    let weight = 400 + 300 * font.bold as u16;
    let style = font.bold as u16 | (font.italic as u16) << 1;

    let mut glyf = Vec::new();
    let mut loca = Vec::new();
    let mut hmtx = Vec::new();
    for g in &glyphs {
        put(&mut loca, (glyf.len() as u32).to_be_bytes());
        glyf.extend(&g.data);
        put(&mut hmtx, g.advance.to_be_bytes());
        put(&mut hmtx, g.left.to_be_bytes());
    }

    put(&mut loca, (glyf.len() as u32).to_be_bytes());
    let words = |list: &[i32]| list.iter().flat_map(|v| (*v as u16).to_be_bytes()).collect::<Vec<u8>>();
    let n = glyphs.len() as i32;
    let box4 = [bbox[0] as i32, bbox[1] as i32, bbox[2] as i32, bbox[3] as i32];
    let mut head = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0x5f, 0x0f, 0x3c, 0xf5];
    head.extend(words(&[11, EM as i32]));
    head.extend([0; 16]);
    head.extend(words(&[box4[0], box4[1], box4[2], box4[3], style as i32, 8, 2, 1, 0]));
    let mut hhea = vec![0, 1, 0, 0];
    hhea.extend(words(&[up as i32, -(down as i32), 0, widest as i32, box4[0], 0, box4[2], 1, 0, 0, 0, 0, 0, 0, 0, n]));
    let mut maxp = vec![0, 1, 0, 0];
    maxp.extend(words(&[n, most(&|g| g.points) as i32, most(&|g| g.contours) as i32, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]));
    let mut post = vec![0, 3, 0, 0];
    post.extend([0; 28]);
    let first = codes.first().map(|c| c.0).unwrap_or(0) as i32;
    let last = codes.last().map(|c| c.0).unwrap_or(0) as i32;
    let select = match style {
        0 => 0x40,
        s => (s as i32 & 1) << 5 | (s as i32 >> 1),
    };
    let mut os2 = words(&[4, widest as i32 / 2, weight as i32, 5, 0, 650, 700, 0, 140, 650, 700, 0, 480, 50, 259, 0]);
    os2.extend([0; 10]);
    os2.extend([0, 0, 0, 1]);
    os2.extend([0; 12]);
    os2.extend(b"FLNS");
    os2.extend(words(&[select, first, last, up as i32, -(down as i32), 0, up as i32, down as i32]));
    os2.extend([0, 0, 0, 1, 0, 0, 0, 0]);
    os2.extend(words(&[0, 0, 0, 32, 2]));

    let tables: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"OS/2", os2), (b"cmap", cmap(&codes)), (b"glyf", glyf), (b"head", head), (b"hhea", hhea), (b"hmtx", hmtx), (b"loca", loca), (b"maxp", maxp), (b"name", names(font)), (b"post", post)];

    join(tables)
}

fn join(tables: Vec<(&[u8; 4], Vec<u8>)>) -> Vec<u8> {
    let n = tables.len();
    let mut out = vec![0, 1, 0, 0];
    for v in [n as u16, 128, 3, n as u16 * 16 - 128] {
        put(&mut out, v.to_be_bytes());
    }

    let mut at = 12 + n * 16;
    let mut body = Vec::new();
    let mut head_at = 0;
    for (tag, data) in &tables {
        out.extend(*tag);
        for v in [checksum(data), at as u32, data.len() as u32] {
            put(&mut out, v.to_be_bytes());
        }

        if *tag == b"head" {
            head_at = at;
        }

        body.extend(data);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }

        at = 12 + n * 16 + body.len();
    }

    out.extend(body);
    let fix = 0xb1b0_afbau32.wrapping_sub(checksum(&out));
    out[head_at + 8..head_at + 12].copy_from_slice(&fix.to_be_bytes());

    out
}
