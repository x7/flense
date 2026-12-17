use swf::{Color, ColorMatrixFilter, ConvolutionFilter, Filter, GradientRecord};
use tiny_skia::Pixmap;

struct Spread {
    blur: (f64, f64),
    passes: u8,
    offset: (f64, f64),
    strength: f32,
}

#[derive(Clone, Copy)]
struct Mode {
    inner: bool,
    knockout: bool,
    source: bool,
    on_top: bool,
}

fn offset(angle: swf::Fixed16, distance: swf::Fixed16, zoom: f64) -> (f64, f64) {
    let (a, d) = (angle.to_f64(), distance.to_f64() * zoom);

    (a.cos() * d, a.sin() * d)
}

fn spread(filter: &Filter, zoom: f64) -> Option<Spread> {
    let out = match filter {
        Filter::BlurFilter(f) => Spread { blur: (f.blur_x.to_f64() * zoom, f.blur_y.to_f64() * zoom), passes: f.num_passes(), offset: (0.0, 0.0), strength: 1.0 },
        Filter::GlowFilter(f) => Spread { blur: (f.blur_x.to_f64() * zoom, f.blur_y.to_f64() * zoom), passes: f.num_passes(), offset: (0.0, 0.0), strength: f.strength.to_f32() },
        Filter::DropShadowFilter(f) => Spread { blur: (f.blur_x.to_f64() * zoom, f.blur_y.to_f64() * zoom), passes: f.num_passes(), offset: offset(f.angle, f.distance, zoom), strength: f.strength.to_f32() },
        Filter::BevelFilter(f) => Spread { blur: (f.blur_x.to_f64() * zoom, f.blur_y.to_f64() * zoom), passes: f.num_passes(), offset: offset(f.angle, f.distance, zoom), strength: f.strength.to_f32() },
        Filter::GradientGlowFilter(f) | Filter::GradientBevelFilter(f) => {
            Spread { blur: (f.blur_x.to_f64() * zoom, f.blur_y.to_f64() * zoom), passes: f.num_passes(), offset: offset(f.angle, f.distance, zoom), strength: f.strength.to_f32() }
        }
        _ => return None,
    };

    Some(out)
}

pub fn margin(filters: &[Filter], zoom: f64) -> (f64, f64) {
    let mut out = (0.0, 0.0);
    for s in filters.iter().filter_map(|f| spread(f, zoom)) {
        out.0 += s.blur.0 * s.passes as f64 / 2.0 + s.offset.0.abs() + 1.0;
        out.1 += s.blur.1 * s.passes as f64 / 2.0 + s.offset.1.abs() + 1.0;
    }

    out
}

fn blur_line(src: &[f32], dst: &mut [f32], size: f64) {
    let half = ((size - 1.0) / 2.0).max(0.0);
    let whole = half.floor() as isize;
    let edge = (half - half.floor()) as f32;
    let len = src.len() as isize;
    let at = |i: isize| match i >= 0 && i < len {
        true => src[i as usize],
        false => 0.0,
    };
    let scale = 1.0 / (whole as f32 * 2.0 + 1.0 + edge * 2.0);
    let mut sum: f32 = (-whole..=whole).map(at).sum();
    for i in 0..len {
        dst[i as usize] = (sum + edge * (at(i - whole - 1) + at(i + whole + 1))) * scale;
        sum += at(i + whole + 1) - at(i - whole);
    }
}

fn blur_plane(plane: &mut [f32], w: usize, h: usize, blur: (f64, f64), passes: u8) {
    let mut src = vec![0.0; w.max(h)];
    let mut dst = vec![0.0; w.max(h)];
    for _ in 0..passes {
        for row in plane.chunks_exact_mut(w).filter(|_| blur.0 > 1.0) {
            src[..w].copy_from_slice(row);
            blur_line(&src[..w], row, blur.0);
        }

        if blur.1 <= 1.0 {
            continue;
        }

        for x in 0..w {
            src.iter_mut().zip(plane[x..].iter().step_by(w)).for_each(|(s, p)| *s = *p);
            blur_line(&src[..h], &mut dst[..h], blur.1);
            plane[x..].iter_mut().step_by(w).zip(&dst).for_each(|(p, d)| *p = *d);
        }
    }
}

fn plane(pix: &Pixmap, ch: usize) -> Vec<f32> {
    pix.data().iter().skip(ch).step_by(4).map(|v| *v as f32).collect()
}

fn blur(pix: &mut Pixmap, s: &Spread) {
    let (w, h) = (pix.width() as usize, pix.height() as usize);
    for ch in 0..4 {
        let mut p = plane(pix, ch);
        blur_plane(&mut p, w, h, s.blur, s.passes);
        pix.data_mut().iter_mut().skip(ch).step_by(4).zip(p).for_each(|(v, n)| *v = n.round().clamp(0.0, 255.0) as u8);
    }
}

fn sample(p: &[f32], w: usize, h: usize, x: isize, y: isize) -> f32 {
    match x >= 0 && y >= 0 && x < w as isize && y < h as isize {
        true => p[y as usize * w + x as usize],
        false => 0.0,
    }
}

fn premul(c: Color, alpha: f32) -> [f32; 4] {
    let a = c.a as f32 / 255.0 * alpha.clamp(0.0, 1.0);

    [c.r as f32 * a, c.g as f32 * a, c.b as f32 * a, 255.0 * a]
}

fn merge(px: &mut [u8], glow: [f32; 4], mode: Mode) {
    let sa = px[3] as f32 / 255.0;
    let ga = glow[3] / 255.0;
    let (keep, put) = match (mode.inner, mode.knockout, mode.source, mode.on_top) {
        (_, _, _, true) => (pass(!mode.knockout) * (1.0 - ga), 1.0),
        (true, true, ..) => (0.0, sa),
        (true, false, true, _) => (1.0 - ga, sa),
        (true, false, false, _) => (0.0, sa),
        (false, true, ..) => (0.0, 1.0 - sa),
        (false, false, true, _) => (1.0, 1.0 - sa),
        (false, false, false, _) => (0.0, 1.0),
    };
    for i in 0..4 {
        px[i] = (px[i] as f32 * keep + glow[i] * put).round().clamp(0.0, 255.0) as u8;
    }
}

fn pass(on: bool) -> f32 {
    on as u8 as f32
}

fn glow(pix: &mut Pixmap, s: &Spread, mode: Mode, ink: impl Fn(f32) -> [f32; 4]) {
    let (w, h) = (pix.width() as usize, pix.height() as usize);
    let mut p = plane(pix, 3);
    if mode.inner {
        p.iter_mut().for_each(|v| *v = 255.0 - *v);
    }

    blur_plane(&mut p, w, h, s.blur, s.passes);
    let (ox, oy) = (s.offset.0.round() as isize, s.offset.1.round() as isize);
    for (i, px) in pix.data_mut().chunks_exact_mut(4).enumerate() {
        let a = sample(&p, w, h, (i % w) as isize - ox, (i / w) as isize - oy) / 255.0 * s.strength;
        merge(px, ink(a.clamp(0.0, 1.0)), mode);
    }
}

fn bevel(pix: &mut Pixmap, s: &Spread, mode: Mode, ink: impl Fn(f32) -> [f32; 4]) {
    let (w, h) = (pix.width() as usize, pix.height() as usize);
    let mut p = plane(pix, 3);
    blur_plane(&mut p, w, h, s.blur, s.passes);
    let (ox, oy) = (s.offset.0.round() as isize, s.offset.1.round() as isize);
    for (i, px) in pix.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        let diff = (sample(&p, w, h, x + ox, y + oy) - sample(&p, w, h, x - ox, y - oy)) / 255.0 * s.strength;
        merge(px, ink(diff.clamp(-1.0, 1.0)), mode);
    }
}

fn ramp(stops: &[GradientRecord], at: f32) -> [f32; 4] {
    let at = at.clamp(0.0, 1.0) * 255.0;
    let hi = stops.iter().position(|s| s.ratio as f32 >= at);
    let (a, b) = match hi {
        None => return stops.last().map(|s| premul(s.color, 1.0)).unwrap_or_default(),
        Some(0) => return premul(stops[0].color, 1.0),
        Some(i) => (stops[i - 1], stops[i]),
    };
    let t = (at - a.ratio as f32) / (b.ratio as f32 - a.ratio as f32).max(1.0);
    let (x, y) = (premul(a.color, 1.0), premul(b.color, 1.0));

    std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t)
}

fn color_matrix(pix: &mut Pixmap, f: &ColorMatrixFilter) {
    let m = &f.matrix;
    for px in pix.data_mut().chunks_exact_mut(4) {
        let a = px[3] as f32;
        let un = |v: u8| match a > 0.0 {
            true => v as f32 * 255.0 / a,
            false => 0.0,
        };
        let src = [un(px[0]), un(px[1]), un(px[2]), a];
        let row = |r: usize| ((0..4).map(|c| m[r * 5 + c] * src[c]).sum::<f32>() + m[r * 5 + 4]).clamp(0.0, 255.0);
        let alpha = row(3);
        for (i, v) in px[..3].iter_mut().enumerate() {
            *v = (row(i) * alpha / 255.0).round() as u8;
        }

        px[3] = alpha.round() as u8;
    }
}

fn convolve(pix: &mut Pixmap, f: &ConvolutionFilter) {
    let (w, h) = (pix.width() as isize, pix.height() as isize);
    let (cols, rows) = (f.num_matrix_cols as isize, f.num_matrix_rows as isize);
    let src = pix.data().to_vec();
    let div = match f.divisor {
        0.0 => 1.0,
        d => d,
    };
    let fetch = |x: isize, y: isize, ch: usize| src[((y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) * 4) as usize + ch] as f32;
    for (i, px) in pix.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = (i as isize % w, i as isize / w);
        let sum = |ch: usize| (0..rows * cols).map(|k| fetch(x + k % cols - cols / 2, y + k / cols - rows / 2, ch) * f.matrix[k as usize]).sum::<f32>() / div + f.bias;
        let alpha = match f.is_preserve_alpha() {
            true => px[3] as f32,
            false => sum(3).clamp(0.0, 255.0),
        };
        let rgb = [0, 1, 2].map(|ch| sum(ch).clamp(0.0, alpha).round() as u8);
        px[..3].copy_from_slice(&rgb);
        px[3] = alpha.round() as u8;
    }
}

pub fn apply(pix: &mut Pixmap, filter: &Filter, zoom: f64) {
    let s = spread(filter, zoom).unwrap_or(Spread { blur: (0.0, 0.0), passes: 0, offset: (0.0, 0.0), strength: 1.0 });
    match filter {
        Filter::BlurFilter(_) => blur(pix, &s),
        Filter::GlowFilter(f) => glow(pix, &s, Mode { inner: f.is_inner(), knockout: f.is_knockout(), source: f.composite_source(), on_top: false }, |a| premul(f.color, a)),
        Filter::DropShadowFilter(f) => glow(pix, &s, Mode { inner: f.is_inner(), knockout: f.is_knockout(), source: !f.hide_object(), on_top: false }, |a| premul(f.color, a)),
        Filter::BevelFilter(f) => {
            let mode = Mode { inner: f.is_inner(), knockout: f.is_knockout(), source: true, on_top: f.is_on_top() };
            bevel(pix, &s, mode, |d| match d >= 0.0 {
                true => premul(f.highlight_color, d),
                false => premul(f.shadow_color, -d),
            });
        }
        Filter::GradientGlowFilter(f) => glow(pix, &s, Mode { inner: f.is_inner(), knockout: f.is_knockout(), source: true, on_top: f.is_on_top() }, |a| ramp(&f.colors, a)),
        Filter::GradientBevelFilter(f) => bevel(pix, &s, Mode { inner: f.is_inner(), knockout: f.is_knockout(), source: true, on_top: f.is_on_top() }, |d| ramp(&f.colors, 0.5 - d / 2.0)),
        Filter::ColorMatrixFilter(f) => color_matrix(pix, f),
        Filter::ConvolutionFilter(f) if f.num_matrix_cols > 0 && f.num_matrix_rows > 0 => convolve(pix, f),
        Filter::ConvolutionFilter(_) => {}
    }
}
