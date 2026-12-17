use std::sync::Arc;

use egui::{Color32, ColorImage, Context, Id, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2, pos2, vec2};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect as Box4, Stroke, Transform};

macro_rules! glyphs {
    ($($name:ident = $art:literal;)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Glyph {
            $($name),*
        }

        $(pub const $name: Glyph = Glyph::$name;)*

        const ART: &[&str] = &[$($art),*];
    };
}

glyphs! {
    SEARCH = "O 7 7 4.3 M 10.2 10.2 L 13.6 13.6";
    X = "M 4.5 4.5 L 11.5 11.5 M 11.5 4.5 L 4.5 11.5";
    PLUS = "M 7.5 3 V 12 M 3 7.5 H 12";
    MINUS = "M 3 7.5 H 12";
    CHECK = "M 3.8 8.2 L 6.6 11 L 12.2 5.2";
    CHEVRON_RIGHT = "M 6.5 4.5 L 10 8 L 6.5 11.5";
    CHEVRON_DOWN = "M 4.5 6.5 L 8 10 L 11.5 6.5";
    CHEVRON_UP = "M 4.5 9.5 L 8 6 L 11.5 9.5";
    CRUMB = "M 7 5.5 L 9.5 8 L 7 10.5";
    ARROW_LEFT = "M 13 7.5 H 3 M 7 3.5 L 3 7.5 L 7 11.5";
    ARROW_RIGHT = "M 3 7.5 H 13 M 9 3.5 L 13 7.5 L 9 11.5";
    COLLAPSE = "M 4.5 2 L 7.5 5 L 10.5 2 M 4.5 13 L 7.5 10 L 10.5 13";
    FOLDER = "M 2.5 12.5 V 3.5 H 6.3 L 7.8 5.5 H 13.5 V 12.5 Z";
    FOLDER_OPEN = "M 12.5 7.5 V 5.5 H 7.8 L 6.3 3.5 H 2.5 V 12.5 L 4.6 7.5 H 14.5 L 12.5 12.5 H 2.5";
    MOVIE = "M 3.5 1.5 H 9.5 L 12.5 4.5 V 14.5 H 3.5 Z M 9.5 1.5 V 4.5 H 12.5 F M 6.4 7.2 L 10.2 9.5 L 6.4 11.8 Z";
    CODE = "M 5 4.5 L 1.5 8 L 5 11.5 M 11 4.5 L 14.5 8 L 11 11.5 M 9.3 3 L 6.7 13";
    CLASS = "R 2.5 2.5 11 11 1.5 M 2.5 6.5 H 13.5 M 5 10 H 9.5";
    INTERFACE = "O 5.5 7.5 3 M 8.5 7.5 H 13.5 M 13.5 4.5 V 10.5";
    BRACES = "M 6.5 2.5 C 4.7 2.5 4.5 3.4 4.5 5 C 4.5 6.7 4 7.5 2.5 7.5 C 4 7.5 4.5 8.3 4.5 10 C 4.5 11.6 4.7 12.5 6.5 12.5 M 9.5 2.5 C 11.3 2.5 11.5 3.4 11.5 5 C 11.5 6.7 12 7.5 13.5 7.5 C 12 7.5 11.5 8.3 11.5 10 C 11.5 11.6 11.3 12.5 9.5 12.5";
    TIMELINE = "M 1.5 3.5 H 14.5 M 4.5 1.5 V 3.5 M 8.5 1.5 V 3.5 M 12.5 1.5 V 3.5 R 2.5 6.5 6 3 0.5 R 6.5 11.5 8 3 0.5";
    IMAGE = "R 2.5 2.5 11 11 1 O 5.8 5.8 1 M 3 12 L 6.5 8.7 L 8.6 10.7 L 10.6 8 L 13.5 11";
    SHAPE = "R 2.5 2.5 7 7 0 O 10 10 3.5";
    MORPH = "R 1.5 1.5 5 5 0 O 11.2 11.2 2.8 M 9 3.5 H 12.5 V 6.5 M 11 5 L 12.5 6.5 L 14 5";
    SPRITE = "R 2.5 2.5 11 11 1 M 5.5 2.5 V 13.5 M 10.5 2.5 V 13.5 M 2.5 6.5 H 5.5 M 2.5 9.5 H 5.5 M 10.5 6.5 H 13.5 M 10.5 9.5 H 13.5";
    BUTTON = "R 1.5 4.5 13 6 1.5 M 5 7.5 H 11";
    TEXT = "M 2.5 5 V 3.5 H 12.5 V 5 M 7.5 3.5 V 12.5 M 5.5 12.5 H 9.5";
    FIELD = "M 4 4.5 H 1.5 V 11.5 H 4 M 9 4.5 H 14.5 V 11.5 H 9 M 6.5 2.5 V 13.5 M 5 2.5 H 8 M 5 13.5 H 8";
    FONT = "M 1.5 12.5 L 5 3.5 L 8.5 12.5 M 2.8 9.5 H 7.2 O 12 10.5 2 M 14 8 V 13";
    SOUND = "M 2.5 6.5 V 9.5 H 4.5 L 8.5 12.5 V 3.5 L 4.5 6.5 Z M 10.7 6 C 11.8 7.2 11.8 8.8 10.7 10 M 12.5 4.3 C 14.7 6.4 14.7 9.6 12.5 11.7";
    VIDEO = "R 1.5 3.5 13 9 1 F M 6.4 5.7 L 10.4 8 L 6.4 10.3 Z";
    BINARY = "R 3.5 2.5 3 4 1 M 9 3.3 L 10.5 2.3 V 7 M 4 10.3 L 5.5 9.3 V 14 R 9.5 9.5 3 4 1";
    TAGS = "M 2.5 2.5 H 8 L 13.6 8.1 L 8.1 13.6 L 2.5 8 Z F O 5.6 5.6 1";
    PLAY = "M 4.5 3 L 12.5 8 L 4.5 13 Z";
    PAUSE = "M 5.5 3.5 V 12.5 M 10.5 3.5 V 12.5";
    SQUARE = "R 4.5 4.5 7 7 0.5";
    SKIP_BACK = "M 3.5 3.5 V 12.5 M 12.5 3.5 L 6 8 L 12.5 12.5 Z";
    SKIP_FORWARD = "M 12.5 3.5 V 12.5 M 3.5 3.5 L 10 8 L 3.5 12.5 Z";
    EYE = "M 1.5 8 C 4 3.2 12 3.2 14.5 8 C 12 12.8 4 12.8 1.5 8 Z O 8 8 2";
    EYE_OFF = "M 1.5 8 C 4 3.2 12 3.2 14.5 8 C 12 12.8 4 12.8 1.5 8 Z M 3 13 L 13 3";
    DOWNLOAD = "M 7.5 2 V 9.5 M 4.5 6.5 L 7.5 9.5 L 10.5 6.5 M 2.5 10.5 V 13.5 H 12.5 V 10.5";
    UPLOAD = "M 7.5 9.5 V 2 M 4.5 5 L 7.5 2 L 10.5 5 M 2.5 10.5 V 13.5 H 12.5 V 10.5";
    TRASH = "M 2.5 4.5 H 13.5 M 6 4.5 V 2.5 H 10 V 4.5 M 4 4.5 L 4.5 13.5 H 11.5 L 12 4.5";
    SAVE = "M 2.5 2.5 H 10.5 L 13.5 5.5 V 13.5 H 2.5 Z M 5.5 13.5 V 9.5 H 10.5 V 13.5 M 5.5 2.5 V 5.5 H 9.5";
    MAXIMIZE = "M 2.5 5.5 V 2.5 H 5.5 M 10.5 2.5 H 13.5 V 5.5 M 13.5 10.5 V 13.5 H 10.5 M 5.5 13.5 H 2.5 V 10.5";
    SCAN = "M 2.5 5.5 V 2.5 H 5.5 M 10.5 2.5 H 13.5 V 5.5 M 13.5 10.5 V 13.5 H 10.5 M 5.5 13.5 H 2.5 V 10.5 M 5 8 H 11";
    CIRCLE_ALERT = "O 8 8 6 M 8 4.8 V 8.8 F O 8 11 0.8";
    CIRCLE_CHECK = "O 8 8 6 M 5.3 8.2 L 7.2 10 L 10.8 6";
    INFO = "O 8 8 6 M 8 7.5 V 11 F O 8 5.2 0.8";
    COPY = "R 5.5 5.5 8 8 1 M 10.5 5.5 V 2.5 H 2.5 V 10.5 H 5.5";
    EXTERNAL_LINK = "M 7 3.5 H 3.5 V 12.5 H 12.5 V 9 M 9.5 2.5 H 13.5 V 6.5 M 13.5 2.5 L 7.5 8.5";
}

pub const SIZE: f32 = 16.0;
const WEIGHT: f32 = 1.15;
const COLS: usize = 8;

#[derive(Default)]
struct Pen {
    line: PathBuilder,
    solid: PathBuilder,
    filled: bool,
    at: (f32, f32),
}

impl Pen {
    fn out(&mut self) -> &mut PathBuilder {
        match self.filled {
            true => &mut self.solid,
            false => &mut self.line,
        }
    }

    fn run(&mut self, op: &str, v: &[f32]) {
        let at = self.at;
        let p = self.out();
        match (op, v) {
            ("M", [x, y]) => p.move_to(*x, *y),
            ("L", [x, y]) => p.line_to(*x, *y),
            ("H", [x]) => p.line_to(*x, at.1),
            ("V", [y]) => p.line_to(at.0, *y),
            ("C", [a, b, c, d, x, y]) => p.cubic_to(*a, *b, *c, *d, *x, *y),
            ("Z", _) => p.close(),
            ("O", [x, y, r]) => p.push_circle(*x, *y, *r),
            ("R", [x, y, w, h, r]) => round(p, *x, *y, *w, *h, *r),
            _ => {}
        }

        self.at = match (op, v) {
            ("H", [x]) => (*x, at.1),
            ("V", [y]) => (at.0, *y),
            (_, [.., x, y]) => (*x, *y),
            _ => at,
        };
    }
}

fn round(p: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    if r <= 0.0 {
        p.push_rect(Box4::from_xywh(x, y, w, h).expect("icon boxes have a size"));
        return;
    }

    let (x1, y1, k) = (x + w, y + h, r * 0.45);
    p.move_to(x + r, y);
    p.line_to(x1 - r, y);
    p.cubic_to(x1 - k, y, x1, y + k, x1, y + r);
    p.line_to(x1, y1 - r);
    p.cubic_to(x1, y1 - k, x1 - k, y1, x1 - r, y1);
    p.line_to(x + r, y1);
    p.cubic_to(x + k, y1, x, y1 - k, x, y1 - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + k, x + k, y, x + r, y);
    p.close();
}

fn trace(art: &str) -> (Option<Path>, Option<Path>) {
    let mut pen = Pen::default();
    let (mut op, mut args) = ("", Vec::new());
    for t in art.split(' ') {
        if let Ok(v) = t.parse::<f32>() {
            args.push(v);
            continue;
        }

        pen.run(op, &args);
        args.clear();
        pen.filled |= t == "F";
        op = t;
    }

    pen.run(op, &args);

    (pen.line.finish(), pen.solid.finish())
}

struct Atlas {
    tex: TextureHandle,
}

fn bake(ctx: &Context, px: usize) -> Atlas {
    let cell = px + 2;
    let rows = ART.len().div_ceil(COLS);
    let mut pix = Pixmap::new((cell * COLS) as u32, (cell * rows) as u32).expect("the icon sheet has a size");
    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 255, 255, 255);
    let stroke = Stroke { width: WEIGHT, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let k = px as f32 / SIZE;
    for (i, art) in ART.iter().enumerate() {
        let at = Transform::from_row(k, 0.0, 0.0, k, (i % COLS * cell + 1) as f32, (i / COLS * cell + 1) as f32);
        let (line, solid) = trace(art);
        line.iter().for_each(|p| pix.stroke_path(p, &paint, &stroke, at, None));
        solid.iter().for_each(|p| pix.fill_path(p, &paint, FillRule::Winding, at, None));
    }

    let img = ColorImage::from_rgba_premultiplied([pix.width() as usize, pix.height() as usize], pix.data());

    Atlas { tex: ctx.load_texture(format!("icons-{px}"), img, TextureOptions::LINEAR) }
}

fn sheet(ctx: &Context, px: usize) -> Arc<Atlas> {
    let id = Id::unique(("icons", px));
    let known = ctx.data(|d| d.get_temp::<Arc<Atlas>>(id));

    known.unwrap_or_else(|| {
        let made = Arc::new(bake(ctx, px));
        ctx.data_mut(|d| d.insert_temp(id, made.clone()));

        made
    })
}

pub fn paint(p: &Painter, mid: Pos2, g: Glyph, size: f32, color: Color32) {
    let ppp = p.ctx().pixels_per_point();
    let px = (size * ppp).round().max(1.0) as usize;
    let atlas = sheet(p.ctx(), px);
    let full = atlas.tex.resolution_vec2();
    let side = px as f32;
    let i = g as usize;
    let cell = side + 2.0;
    let from = vec2((i % COLS) as f32 * cell + 1.0, (i / COLS) as f32 * cell + 1.0);
    let uv = Rect::from_min_size((from / full).to_pos2(), Vec2::splat(side) / full);
    let near = |v: f32| ((v - size / 2.0) * ppp).round() / ppp;
    let at = Rect::from_min_size(pos2(near(mid.x), near(mid.y)), Vec2::splat(side / ppp));
    p.image(atlas.tex.id(), at, uv, color);
}
