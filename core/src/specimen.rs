use tiny_skia::{FillRule, Paint, Pixmap};

use crate::font::FontData;
use crate::geom::{Bounds, Mat};
use crate::render::to_path;
use crate::shape;

fn advance(f: &FontData, idx: usize) -> f64 {
    let known = f.advances.get(idx).copied().filter(|a| *a > 0.0);

    known.map(|a| a / f.em).unwrap_or_else(|| {
        let b = f.glyphs.get(idx).map(|g| shape::bounds(g)).unwrap_or(Bounds::EMPTY);

        match b.is_empty() {
            true => 0.3,
            false => b.x1 * 20.0 / f.em + 0.06,
        }
    })
}

pub fn glyphs(f: &FontData, list: &[usize], size: f64) -> Option<Pixmap> {
    let wide: f64 = list.iter().map(|i| advance(f, *i)).sum::<f64>() * size;
    let (up, down) = (size * 1.05, size * 0.4);
    let pad = size * 0.12;
    let mut pix = Pixmap::new((wide + pad * 2.0).ceil().clamp(1.0, 8000.0) as u32, (up + down).ceil().max(1.0) as u32)?;
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(255, 255, 255, 255);
    let k = size / f.em * 20.0;
    let mut x = pad;
    for i in list {
        if let Some(p) = f.glyphs.get(*i).and_then(|g| to_path(g, true)) {
            let at = Mat { a: k, b: 0.0, c: 0.0, d: k, tx: x, ty: up };
            pix.fill_path(&p, &paint, FillRule::EvenOdd, at.skia(), None);
        }

        x += advance(f, *i) * size;
    }

    Some(pix)
}

pub fn line(f: &FontData, text: &str, size: f64) -> Option<Pixmap> {
    let list: Vec<usize> = text.encode_utf16().filter_map(|c| f.index_of(c)).collect();
    let picked = match list.is_empty() {
        true => (0..f.glyphs.len().min(5)).collect(),
        false => list,
    };

    glyphs(f, &picked, size)
}
