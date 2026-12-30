use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::{Arc, OnceLock};

use parking_lot::{Mutex, RwLock};
use swf::{BlendMode, ButtonState, Color, FillStyle, Gradient, GradientSpread, LineCapStyle, LineJoinStyle, LineStyle, ShapeFlag, Tag};
use tiny_skia::{FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Mask, MaskType, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapPaint, PremultipliedColorU8, RadialGradient, Shader, SpreadMode, Stroke, Transform};

use crate::bitmap;
use crate::document::{Document, Kind};
use crate::filters;
use crate::font::{self, FontData, Fonts, Letter};
use crate::geom::{Bounds, Mat, Tint};
use crate::shape::{self, Ink, Outline, Seg};
use crate::sysfont;
use crate::timeline::{Placed, Timeline};
use crate::video::Reel;

const MAX_DEPTH: u8 = 48;
const MAX_SIDE: f64 = 8192.0;

pub struct Drawn {
    pub path: Option<Path>,
    pub ink: Ink,
    pub rule: FillRule,
}

type Cache<K, V> = RwLock<HashMap<K, V>>;

pub struct Stage {
    pub doc: Arc<Document>,
    shapes: Cache<(u16, u16), Arc<Vec<Drawn>>>,
    bitmaps: Cache<u16, Option<Arc<Pixmap>>>,
    timelines: Cache<Option<u16>, Arc<Timeline>>,
    fonts: Cache<u16, Option<Arc<FontData>>>,
    glyphs: Cache<(u16, usize), Option<Arc<Path>>>,
    letters: Cache<u16, Arc<Vec<Letter>>>,
    bounds: Cache<(Option<u16>, usize), Bounds>,
    reels: Cache<u16, Option<Arc<Mutex<Reel>>>>,
    device: Cache<(String, bool, bool), Option<Arc<FontData>>>,
    grids: OnceLock<HashMap<u16, Bounds>>,
    used: OnceLock<BTreeSet<u16>>,
}

#[derive(Clone, Copy)]
struct Cell {
    area: Bounds,
    mat: Mat,
}

fn cells(all: &Bounds, grid: &Bounds, by: (f64, f64)) -> Vec<Cell> {
    let side = |low: f64, high: f64, g0: f64, g1: f64, s: f64| {
        let (a, b) = ((g0 - low).max(0.0), (high - g1).max(0.0));
        let fit = ((high - low) * s / (a + b).max(1e-6)).min(1.0) / s;
        let (near, far) = (low + a * fit, high - b * fit);

        [(low, g0, low, near), (g0, g1, near, far), (g1, high, far, high)]
    };
    let across = side(all.x0, all.x1, grid.x0, grid.x1, by.0);
    let down = side(all.y0, all.y1, grid.y0, grid.y1, by.1);
    let line = |(f0, f1, t0, t1): (f64, f64, f64, f64)| {
        let k = (t1 - t0) / (f1 - f0).max(1e-6);

        (k, t0 - f0 * k)
    };
    let mut out = Vec::new();
    for (i, x) in across.into_iter().enumerate() {
        for (j, y) in down.into_iter().enumerate().filter(|(_, y)| x.1 > x.0 && y.1 > y.0) {
            let ((sx, tx), (sy, ty)) = (line(x), line(y));
            let pad = |low: bool, v: f64, by: f64| match low {
                true => v + by,
                false => v,
            };
            let area = Bounds { x0: pad(i == 0, x.2, -1e4), x1: pad(i == 2, x.3, 1e4), y0: pad(j == 0, y.2, -1e4), y1: pad(j == 2, y.3, 1e4) };
            out.push(Cell { area, mat: Mat { a: sx, b: 0.0, c: 0.0, d: sy, tx, ty } });
        }
    }

    out
}

#[derive(Clone, Copy)]
struct Pass<'m> {
    mat: Mat,
    tint: Tint,
    solid: bool,
    mask: Option<&'m Mask>,
    zoom: f64,
    level: u8,
    cells: Option<&'m [Cell]>,
}

fn cached<K: Hash + Eq + Clone, V: Clone>(cache: &Cache<K, V>, key: K, make: impl FnOnce() -> V) -> V {
    let hit = cache.read().get(&key).cloned();
    if let Some(v) = hit {
        return v;
    }

    let v = make();
    cache.write().insert(key, v.clone());

    v
}

pub fn to_path(segs: &[Seg], close: bool) -> Option<Path> {
    let px = |v: i32| v as f32 / 20.0;
    let mut b = PathBuilder::new();
    let mut open = false;
    for seg in segs {
        match *seg {
            Seg::Move(x, y) => {
                if close && open {
                    b.close();
                }

                b.move_to(px(x), px(y));
                open = true;
            }
            Seg::Line(x, y) => b.line_to(px(x), px(y)),
            Seg::Quad(cx, cy, x, y) => b.quad_to(px(cx), px(cy), px(x), px(y)),
        }
    }

    if close && open {
        b.close();
    }

    b.finish()
}

fn skia_color(c: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a)
}

pub fn bitmap_to_pixmap(bmp: &bitmap::Bitmap) -> Option<Pixmap> {
    let mut pix = Pixmap::new(bmp.width, bmp.height)?;
    for (dst, src) in pix.pixels_mut().iter_mut().zip(bmp.rgba.chunks_exact(4)) {
        *dst = tiny_skia::ColorU8::from_rgba(src[0], src[1], src[2], src[3]).premultiply();
    }

    Some(pix)
}

fn tinted(pix: &Pixmap, tint: &Tint) -> Pixmap {
    let mut out = pix.clone();
    for px in out.pixels_mut() {
        let c = px.demultiply();
        let t = tint.apply(Color { r: c.red(), g: c.green(), b: c.blue(), a: c.alpha() });
        *px = match c.alpha() {
            0 => PremultipliedColorU8::TRANSPARENT,
            _ => tiny_skia::ColorU8::from_rgba(t.r, t.g, t.b, t.a).premultiply(),
        };
    }

    out
}

fn gradient_shader(g: &Gradient, focal: Option<f64>, tint: &Tint) -> Option<Shader<'static>> {
    let stops: Vec<GradientStop> = g.records.iter().map(|r| GradientStop::new(r.ratio as f32 / 255.0, skia_color(tint.apply(r.color)))).collect();
    let mode = match g.spread {
        GradientSpread::Pad => SpreadMode::Pad,
        GradientSpread::Reflect => SpreadMode::Reflect,
        GradientSpread::Repeat => SpreadMode::Repeat,
    };
    let ts = Mat::from_swf(&g.matrix).skia();
    let pt = tiny_skia::Point::from_xy;
    const R: f32 = 819.2;

    match focal {
        None => LinearGradient::new(pt(-R, 0.0), pt(R, 0.0), stops, mode, ts),
        Some(f) => RadialGradient::new(pt(f.clamp(-0.98, 0.98) as f32 * R, 0.0), pt(0.0, 0.0), R, stops, mode, ts),
    }
}

fn stroke_of(line: &LineStyle, scale: f64) -> Stroke {
    let fixed = !line.allow_scale_x() && !line.allow_scale_y();
    let width = match fixed {
        true => line.width().to_pixels() / scale,
        false => line.width().to_pixels(),
    };
    let (join, miter) = match line.join_style() {
        LineJoinStyle::Round => (LineJoin::Round, 4.0),
        LineJoinStyle::Bevel => (LineJoin::Bevel, 4.0),
        LineJoinStyle::Miter(m) => (LineJoin::Miter, m.to_f32().max(1.0)),
    };
    let cap = match line.start_cap() {
        LineCapStyle::Round => LineCap::Round,
        LineCapStyle::None => LineCap::Butt,
        LineCapStyle::Square => LineCap::Square,
    };

    Stroke { width: width.max(1.0 / scale) as f32, miter_limit: miter, line_cap: cap, line_join: join, dash: None }
}

fn skia_blend(mode: BlendMode) -> Option<tiny_skia::BlendMode> {
    let out = match mode {
        BlendMode::Normal | BlendMode::Layer => tiny_skia::BlendMode::SourceOver,
        BlendMode::Multiply => tiny_skia::BlendMode::Multiply,
        BlendMode::Screen => tiny_skia::BlendMode::Screen,
        BlendMode::Lighten => tiny_skia::BlendMode::Lighten,
        BlendMode::Darken => tiny_skia::BlendMode::Darken,
        BlendMode::Difference => tiny_skia::BlendMode::Difference,
        BlendMode::Add => tiny_skia::BlendMode::Plus,
        BlendMode::Overlay => tiny_skia::BlendMode::Overlay,
        BlendMode::HardLight => tiny_skia::BlendMode::HardLight,
        BlendMode::Alpha => tiny_skia::BlendMode::DestinationIn,
        BlendMode::Erase => tiny_skia::BlendMode::DestinationOut,
        BlendMode::Subtract | BlendMode::Invert => return None,
    };

    Some(out)
}

fn blend_by_hand(canvas: &mut Pixmap, layer: &Pixmap, at: (i32, i32), mode: BlendMode, mask: Option<&Mask>) {
    let (cw, lw) = (canvas.width() as i32, layer.width() as i32);
    let data = canvas.data_mut();
    for (i, src) in layer.data().chunks_exact(4).enumerate().filter(|(_, s)| s[3] > 0) {
        let (x, y) = (at.0 + i as i32 % lw, at.1 + i as i32 / lw);
        let idx = (y * cw + x) as usize;
        let cover = mask.map(|m| m.data()[idx] as f32 / 255.0).unwrap_or(1.0);
        let sa = src[3] as f32 / 255.0 * cover;
        let dst = &mut data[idx * 4..idx * 4 + 4];
        let da = dst[3] as f32;
        for ch in 0..3 {
            let d = dst[ch] as f32;
            let out = match mode {
                BlendMode::Invert => d * (1.0 - sa) + (da - d) * sa,
                _ => (d - src[ch] as f32 * cover).max(0.0),
            };
            dst[ch] = out.round() as u8;
        }
    }
}

impl Stage {
    pub fn new(doc: Arc<Document>) -> Stage {
        Stage {
            doc,
            shapes: Default::default(),
            bitmaps: Default::default(),
            timelines: Default::default(),
            fonts: Default::default(),
            glyphs: Default::default(),
            letters: Default::default(),
            bounds: Default::default(),
            reels: Default::default(),
            device: Default::default(),
            grids: OnceLock::new(),
            used: OnceLock::new(),
        }
    }

    pub fn timeline(&self, sprite: Option<u16>) -> Arc<Timeline> {
        cached(&self.timelines, sprite, || Arc::new(Timeline::of(&self.doc, sprite)))
    }

    pub fn bitmap(&self, id: u16) -> Option<Arc<Pixmap>> {
        cached(&self.bitmaps, id, || bitmap::decode(&self.doc, id).ok().as_ref().and_then(bitmap_to_pixmap).map(Arc::new))
    }

    pub fn outlines(&self, id: u16, ratio: u16) -> Vec<Outline> {
        match self.doc.parse_char(id) {
            Some(Tag::DefineShape(s)) => shape::outlines(&s.styles.fill_styles, &s.styles.line_styles, &s.shape, s.flags.contains(ShapeFlag::NON_ZERO_WINDING_RULE)),
            Some(Tag::DefineMorphShape(m)) => shape::morph(&m, ratio),
            _ => Vec::new(),
        }
    }

    fn drawn(&self, id: u16, ratio: u16) -> Arc<Vec<Drawn>> {
        cached(&self.shapes, (id, ratio), || {
            let rule = |nonzero| match nonzero {
                true => FillRule::Winding,
                false => FillRule::EvenOdd,
            };
            let list = self.outlines(id, ratio).into_iter().map(|o| Drawn { path: to_path(&o.segs, matches!(o.ink, Ink::Fill(_))), ink: o.ink, rule: rule(o.nonzero) }).collect();

            Arc::new(list)
        })
    }

    pub fn letters(&self, id: u16) -> Arc<Vec<Letter>> {
        cached(&self.letters, id, || {
            let list = match self.doc.parse_char(id) {
                Some(Tag::DefineText(t) | Tag::DefineText2(t)) => font::static_letters(&t, self),
                Some(Tag::DefineEditText(t)) => font::edit_letters(&self.doc, &t, self),
                _ => Vec::new(),
            };

            Arc::new(list)
        })
    }

    fn glyph_path(&self, font: u16, idx: usize) -> Option<Arc<Path>> {
        cached(&self.glyphs, (font, idx), || {
            let data = self.font(font)?;

            to_path(data.glyphs.get(idx)?, true).map(Arc::new)
        })
    }

    pub fn film(&self, id: u16, frame: u16) -> Option<Arc<Pixmap>> {
        let reel = cached(&self.reels, id, || Reel::open(&self.doc, id).map(|r| Arc::new(Mutex::new(r))))?;

        reel.lock().show(frame)
    }

    fn grid(&self, id: u16) -> Option<Bounds> {
        let all = self.grids.get_or_init(|| {
            let tags = self.doc.tags.iter().filter(|t| t.kind() == Some(swf::TagCode::DefineScalingGrid));

            tags.filter_map(|t| match t.parse(self.doc.version()) {
                Ok(Tag::DefineScalingGrid { id, splitter_rect }) => Some((id, Bounds::from_swf(&splitter_rect))),
                _ => None,
            }).collect()
        });

        all.get(&id).copied()
    }

    fn sliced(&self, p: &Placed, age: usize) -> Option<Vec<Cell>> {
        let grid = self.grid(p.id)?;
        let m = &p.matrix;
        let same = (m.a - 1.0).abs() < 1e-3 && (m.d - 1.0).abs() < 1e-3;
        if same || !m.upright() || m.a <= 0.0 || m.d <= 0.0 {
            return None;
        }

        let mut all = self.char_bounds(p.id, age);
        all.union(&grid);

        Some(cells(&all, &grid, (m.a, m.d)))
    }

    fn letters_used(&self) -> &BTreeSet<u16> {
        self.used.get_or_init(|| {
            let texts = self.doc.chars.values().filter(|c| c.kind == Kind::EditText).filter_map(|c| match self.doc.parse_char(c.id) {
                Some(Tag::DefineEditText(t)) => Some(font::runs(&self.doc, &t)),
                _ => None,
            });
            let mut out: BTreeSet<u16> = (0x20..0x7f).collect();
            texts.flatten().for_each(|r| out.extend(r.text.encode_utf16()));

            out
        })
    }

    pub fn frame_count(&self, id: Option<u16>) -> usize {
        match id.and_then(|id| self.doc.chars.get(&id)).map(|c| c.kind) {
            None | Some(Kind::Sprite) => self.timeline(id).frames.len().max(1),
            Some(Kind::Morph) => 64,
            Some(Kind::Button) => 4,
            Some(Kind::Video) => match id.and_then(|i| self.doc.parse_char(i)) {
                Some(Tag::DefineVideoStream(v)) => v.num_frames.max(1) as usize,
                _ => 1,
            },
            _ => 1,
        }
    }

    pub fn char_bounds(&self, id: u16, frame: usize) -> Bounds {
        self.bounds_at(Some(id), frame, 0)
    }

    pub fn full_bounds(&self, id: u16) -> Bounds {
        let mut out = Bounds::EMPTY;
        for f in 0..self.frame_count(Some(id)) {
            out.union(&self.char_bounds(id, f));
        }

        out
    }

    fn bounds_at(&self, id: Option<u16>, frame: usize, level: u8) -> Bounds {
        if level > MAX_DEPTH {
            return Bounds::EMPTY;
        }

        let key = (id, frame % self.frame_count(id));

        cached(&self.bounds, key, || self.measure(id, key.1, level))
    }

    fn measure(&self, id: Option<u16>, frame: usize, level: u8) -> Bounds {
        let kind = id.and_then(|id| self.doc.chars.get(&id)).map(|c| c.kind);
        if matches!(kind, None | Some(Kind::Sprite)) {
            let tl = self.timeline(id);

            return self.list_bounds(tl.frame(frame).map(|f| f.placed.as_slice()).unwrap_or(&[]), frame, level);
        }

        let id = id.unwrap_or(0);
        match self.doc.parse_char(id) {
            Some(Tag::DefineShape(s)) => Bounds::from_swf(&s.shape_bounds),
            Some(Tag::DefineMorphShape(m)) => {
                let mut b = Bounds::from_swf(&m.start.shape_bounds);
                b.union(&Bounds::from_swf(&m.end.shape_bounds));

                b
            }
            Some(Tag::DefineText(t) | Tag::DefineText2(t)) => Bounds::from_swf(&t.bounds).through(&Mat::from_swf(&t.matrix)),
            Some(Tag::DefineEditText(t)) => Bounds::from_swf(t.bounds()),
            Some(Tag::DefineButton(_) | Tag::DefineButton2(_)) => self.list_bounds(&self.button_list(id, frame), 0, level),
            Some(Tag::DefineVideoStream(v)) => Bounds { x0: 0.0, y0: 0.0, x1: v.width as f64, y1: v.height as f64 },
            _ => self.bitmap(id).map(|p| Bounds { x0: 0.0, y0: 0.0, x1: p.width() as f64, y1: p.height() as f64 }).unwrap_or(Bounds::EMPTY),
        }
    }

    fn list_bounds(&self, list: &[Arc<Placed>], frame: usize, level: u8) -> Bounds {
        let mut out = Bounds::EMPTY;
        for p in list.iter().filter(|p| p.clip_depth.is_none() && p.visible) {
            let inner = self.bounds_at(Some(p.id), frame.saturating_sub(p.since), level + 1).through(&p.matrix);
            let (mx, my) = filters::margin(&p.filters, 1.0);
            out.union(&inner.grow(mx, my));
        }

        out
    }

    pub fn button_list(&self, id: u16, state: usize) -> Vec<Arc<Placed>> {
        let want = [ButtonState::UP, ButtonState::OVER, ButtonState::DOWN, ButtonState::HIT_TEST][state.min(3)];
        let button = match self.doc.parse_char(id) {
            Some(Tag::DefineButton(b) | Tag::DefineButton2(b)) => b,
            _ => return Vec::new(),
        };
        let mut list: Vec<Arc<Placed>> = button.records.iter().filter(|r| r.states.contains(want)).map(|r| {
            Arc::new(Placed {
                id: r.id,
                depth: r.depth,
                matrix: Mat::from_swf(&r.matrix),
                tint: Tint::from_swf(&r.color_transform),
                ratio: 0,
                name: None,
                clip_depth: None,
                filters: r.filters.clone(),
                blend: r.blend_mode,
                visible: true,
                background: None,
                since: 0,
                tag: 0,
            })
        }).collect();
        list.sort_by_key(|p| p.depth);

        list
    }

    pub fn render_char(&self, id: u16, frame: usize, view: Bounds, zoom: f64) -> Option<Pixmap> {
        let (mut pix, pass) = open_canvas(view, zoom)?;
        let ratio = match self.doc.chars.get(&id).map(|c| c.kind) {
            Some(Kind::Video) => frame.min(65535) as u16,
            _ => (frame * 65535 / 63).min(65535) as u16,
        };
        self.draw(&mut pix, id, frame, ratio, pass);

        Some(pix)
    }

    pub fn render_shown(&self, list: &[crate::pick::Shown], view: Bounds, zoom: f64) -> Option<Pixmap> {
        let (mut pix, pass) = open_canvas(view, zoom)?;
        let placed: Vec<Arc<Placed>> = list.iter().map(|s| Arc::new(Placed { since: 1000 - s.age.min(1000), ..(*s.placed).clone() })).collect();
        self.draw_list(&mut pix, &placed, 1000, pass);

        Some(pix)
    }

    pub fn render_root(&self, frame: usize, zoom: f64, background: bool) -> Option<Pixmap> {
        let (mut pix, pass) = open_canvas(Bounds::from_swf(&self.doc.header.stage_size), zoom)?;
        if let Some(c) = self.doc.background.filter(|_| background) {
            pix.fill(skia_color(c));
        }

        let tl = self.timeline(None);
        if let Some(f) = tl.frame(frame) {
            self.draw_list(&mut pix, &f.placed, frame, pass);
        }

        Some(pix)
    }

    fn draw(&self, canvas: &mut Pixmap, id: u16, frame: usize, ratio: u16, pass: Pass) {
        let kind = match self.doc.chars.get(&id) {
            Some(c) if pass.level < MAX_DEPTH => c.kind,
            _ => return,
        };
        match kind {
            Kind::Shape => self.draw_outlines(canvas, &self.drawn(id, 0), &pass),
            Kind::Morph => self.draw_outlines(canvas, &self.drawn(id, ratio), &pass),
            Kind::Sprite => {
                let tl = self.timeline(Some(id));
                if let Some(f) = tl.frame(frame) {
                    self.draw_list(canvas, &f.placed, frame % tl.frames.len(), pass);
                }
            }
            Kind::Button => self.draw_list(canvas, &self.button_list(id, frame.min(3)), 0, pass),
            Kind::Text | Kind::EditText => self.draw_letters(canvas, id, &pass),
            Kind::Image => self.draw_image(canvas, self.bitmap(id), &pass),
            Kind::Video => self.draw_image(canvas, self.film(id, ratio), &pass),
            _ => {}
        }
    }

    fn draw_list(&self, canvas: &mut Pixmap, list: &[Arc<Placed>], frame: usize, pass: Pass) {
        let mut clips: Vec<(u16, Mask)> = Vec::new();
        for p in list.iter().filter(|p| p.visible) {
            clips.retain(|(until, _)| *until >= p.depth);
            let inner = Pass { mask: clips.last().map(|(_, m)| m).or(pass.mask), level: pass.level + 1, cells: None, ..pass };
            let age = frame.saturating_sub(p.since);
            if let Some(until) = p.clip_depth {
                let mask = self.make_mask(canvas, p, age, &inner);
                clips.extend(mask.map(|m| (until, m)));
                continue;
            }

            match pass.cells.filter(|_| self.doc.chars.get(&p.id).is_some_and(|c| c.kind == Kind::Shape)) {
                Some(cells) => self.draw_cells(canvas, p, age, &inner, cells),
                None => self.draw_placed(canvas, p, age, inner),
            }
        }
    }

    fn draw_cells(&self, canvas: &mut Pixmap, p: &Placed, age: usize, pass: &Pass, cells: &[Cell]) {
        for c in cells {
            let b = &c.area;
            let spot = tiny_skia::Rect::from_ltrb(b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32).map(PathBuilder::from_rect);
            let (path, mut mask) = match (spot, Mask::new(canvas.width(), canvas.height())) {
                (Some(p), Some(m)) => (p, m),
                _ => continue,
            };
            mask.fill_path(&path, FillRule::Winding, false, pass.mat.skia());
            join(&mut mask, pass.mask);
            self.draw_placed(canvas, p, age, Pass { mat: pass.mat.then(&c.mat), mask: Some(&mask), ..*pass });
        }
    }

    fn make_mask(&self, canvas: &Pixmap, p: &Placed, age: usize, pass: &Pass) -> Option<Mask> {
        let mut pix = Pixmap::new(canvas.width(), canvas.height())?;
        let cells = self.sliced(p, age);
        self.draw(&mut pix, p.id, age, p.ratio, Pass { cells: cells.as_deref(), mat: pass.mat.then(&p.matrix), solid: true, mask: None, ..*pass });
        let mut mask = Mask::from_pixmap(pix.as_ref(), MaskType::Alpha);
        join(&mut mask, pass.mask);

        Some(mask)
    }

    fn draw_placed(&self, canvas: &mut Pixmap, p: &Placed, age: usize, pass: Pass) {
        let mat = pass.mat.then(&p.matrix);
        let tint = pass.tint.then(&p.tint);
        let cells = self.sliced(p, age);
        let pass = Pass { cells: cells.as_deref(), ..pass };
        let plain = p.blend == BlendMode::Normal && p.filters.is_empty() && p.background.is_none();
        if plain || pass.solid {
            self.draw(canvas, p.id, age, p.ratio, Pass { mat, tint, ..pass });
            return;
        }

        let (mx, my) = filters::margin(&p.filters, pass.zoom);
        let area = self.char_bounds(p.id, age).through(&mat).grow(mx + 2.0, my + 2.0);
        let x0 = area.x0.floor().max(-mx);
        let y0 = area.y0.floor().max(-my);
        let x1 = area.x1.ceil().min(canvas.width() as f64 + mx);
        let y1 = area.y1.ceil().min(canvas.height() as f64 + my);
        if x1 <= x0 || y1 <= y0 {
            return;
        }

        let (x0, y0) = (x0.floor(), y0.floor());
        let mut layer = match Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32) {
            Some(l) => l,
            None => return,
        };
        if let Some(c) = p.background {
            layer.fill(skia_color(c));
        }

        let shifted = Mat::shift(-x0, -y0).then(&mat);
        self.draw(&mut layer, p.id, age, p.ratio, Pass { mat: shifted, tint, mask: None, ..pass });
        for f in &p.filters {
            filters::apply(&mut layer, f, pass.zoom);
        }

        let at = (x0 as i32, y0 as i32);
        match skia_blend(p.blend) {
            Some(mode) => canvas.draw_pixmap(at.0, at.1, layer.as_ref(), &PixmapPaint { opacity: 1.0, blend_mode: mode, quality: FilterQuality::Nearest }, Transform::identity(), pass.mask),
            None => self.composite_odd(canvas, &layer, at, p.blend, pass.mask),
        }
    }

    fn composite_odd(&self, canvas: &mut Pixmap, layer: &Pixmap, at: (i32, i32), mode: BlendMode, mask: Option<&Mask>) {
        let mut full = match Pixmap::new(canvas.width(), canvas.height()) {
            Some(f) => f,
            None => return,
        };
        full.draw_pixmap(at.0, at.1, layer.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        blend_by_hand(canvas, &full, (0, 0), mode, mask);
    }

    fn draw_outlines(&self, canvas: &mut Pixmap, list: &[Drawn], pass: &Pass) {
        let ts = pass.mat.skia();
        let scale = pass.mat.mean_scale().max(1e-6);
        for d in list {
            let path = match &d.path {
                Some(p) => p,
                None => continue,
            };
            match &d.ink {
                Ink::Fill(style) => self.with_paint(style, pass, |paint| canvas.fill_path(path, paint, d.rule, ts, pass.mask)),
                Ink::Stroke(line) => self.with_paint(line.fill_style(), pass, |paint| canvas.stroke_path(path, paint, &stroke_of(line, scale), ts, pass.mask)),
            }
        }
    }

    fn with_paint(&self, style: &FillStyle, pass: &Pass, draw: impl FnOnce(&Paint)) {
        let mut paint = Paint { anti_alias: true, ..Default::default() };
        if pass.solid {
            draw(&paint);
            return;
        }

        if let FillStyle::Bitmap { id, matrix, is_smoothed, is_repeating } = style {
            if let Some(base) = self.bitmap(*id) {
                self.with_bitmap_paint(base, &Mat::from_swf(matrix).then(&Mat::scale(0.05, 0.05)), (*is_smoothed, *is_repeating), pass, draw);
            }

            return;
        }

        let shader = match style {
            FillStyle::Color(c) => Some(Shader::SolidColor(skia_color(pass.tint.apply(*c)))),
            FillStyle::LinearGradient(g) => gradient_shader(g, None, &pass.tint),
            FillStyle::RadialGradient(g) => gradient_shader(g, Some(0.0), &pass.tint),
            FillStyle::FocalGradient { gradient, focal_point } => gradient_shader(gradient, Some(focal_point.to_f64()), &pass.tint),
            FillStyle::Bitmap { .. } => None,
        };
        if let Some(s) = shader {
            paint.shader = s;
            draw(&paint);
        }
    }

    fn with_bitmap_paint(&self, base: Arc<Pixmap>, mat: &Mat, (smooth, repeat): (bool, bool), pass: &Pass, draw: impl FnOnce(&Paint)) {
        let pix = match pass.tint == Tint::NONE {
            true => base,
            false => Arc::new(tinted(&base, &pass.tint)),
        };
        let quality = match smooth {
            true => FilterQuality::Bilinear,
            false => FilterQuality::Nearest,
        };
        let spread = match repeat {
            true => SpreadMode::Repeat,
            false => SpreadMode::Pad,
        };
        let paint = Paint { anti_alias: true, shader: Pattern::new((*pix).as_ref(), spread, quality, 1.0, mat.skia()), ..Default::default() };
        draw(&paint);
    }

    fn draw_image(&self, canvas: &mut Pixmap, pix: Option<Arc<Pixmap>>, pass: &Pass) {
        let size = pix.as_ref().and_then(|p| tiny_skia::Rect::from_xywh(0.0, 0.0, p.width() as f32, p.height() as f32));
        if let (Some(rect), Some(pix)) = (size, pix) {
            self.with_bitmap_paint(pix, &Mat::IDENTITY, (true, false), pass, |paint| canvas.fill_rect(rect, paint, pass.mat.skia(), pass.mask));
        }
    }

    fn draw_letters(&self, canvas: &mut Pixmap, id: u16, pass: &Pass) {
        for l in self.letters(id).iter() {
            let path = match self.glyph_path(l.font, l.glyph) {
                Some(p) => p,
                None => continue,
            };
            let ts = pass.mat.then(&l.at).skia();
            self.with_paint(&FillStyle::Color(l.color), pass, |paint| canvas.fill_path(&path, paint, FillRule::EvenOdd, ts, pass.mask));
        }
    }
}

impl Fonts for Stage {
    fn font(&self, id: u16) -> Option<Arc<FontData>> {
        let made = self.device.read().values().flatten().find(|f| f.id == id).cloned();

        made.or_else(|| cached(&self.fonts, id, || FontData::load(&self.doc, id).map(Arc::new)))
    }

    fn device(&self, name: &str, bold: bool, italic: bool) -> Option<Arc<FontData>> {
        let key = (name.to_string(), bold, italic);
        let letters = self.letters_used();
        let mut all = self.device.write();
        let taken = all.len();
        let free = || (0..=u16::MAX).rev().filter(|i| !self.doc.chars.contains_key(i)).nth(taken);

        all.entry(key).or_insert_with(|| sysfont::find(free()?, name, bold, italic, letters).map(Arc::new)).clone()
    }

    fn font_named(&self, name: &str, bold: bool, italic: bool) -> Option<Arc<FontData>> {
        let all: Vec<Arc<FontData>> = self.doc.chars.values().filter(|c| c.kind == Kind::Font).filter_map(|c| self.font(c.id)).filter(|f| f.name.eq_ignore_ascii_case(name) && !f.glyphs.is_empty()).collect();

        all.iter().find(|f| f.bold == bold && f.italic == italic).or(all.first()).cloned()
    }
}

fn join(mask: &mut Mask, outer: Option<&Mask>) {
    if let Some(o) = outer {
        mask.data_mut().iter_mut().zip(o.data()).for_each(|(a, b)| *a = (*a as u16 * *b as u16 / 255) as u8);
    }
}

fn open_canvas(view: Bounds, zoom: f64) -> Option<(Pixmap, Pass<'static>)> {
    if view.is_empty() {
        return None;
    }

    let fit = (MAX_SIDE / view.width()).min(MAX_SIDE / view.height()).min(zoom);
    let pix = Pixmap::new((view.width() * fit).ceil().max(1.0) as u32, (view.height() * fit).ceil().max(1.0) as u32)?;
    let mat = Mat::scale(fit, fit).then(&Mat::shift(-view.x0, -view.y0));

    Some((pix, Pass { mat, tint: Tint::NONE, solid: false, mask: None, zoom: fit, level: 0, cells: None }))
}
