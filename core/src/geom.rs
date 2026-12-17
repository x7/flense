use swf::{Color, Matrix, Rectangle, Twips};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Mat {
    pub const IDENTITY: Mat = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 };

    pub fn scale(x: f64, y: f64) -> Mat {
        Mat { a: x, d: y, ..Mat::IDENTITY }
    }

    pub fn shift(x: f64, y: f64) -> Mat {
        Mat { tx: x, ty: y, ..Mat::IDENTITY }
    }

    pub fn from_swf(m: &Matrix) -> Mat {
        Mat { a: m.a.to_f64(), b: m.b.to_f64(), c: m.c.to_f64(), d: m.d.to_f64(), tx: m.tx.to_pixels(), ty: m.ty.to_pixels() }
    }

    pub fn to_swf(&self) -> Matrix {
        let f = swf::Fixed16::from_f64;

        Matrix { a: f(self.a), b: f(self.b), c: f(self.c), d: f(self.d), tx: Twips::from_pixels(self.tx), ty: Twips::from_pixels(self.ty) }
    }

    pub fn upright(&self) -> bool {
        self.b.abs() < 1e-5 && self.c.abs() < 1e-5
    }

    pub fn inverse(&self) -> Option<Mat> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-9 {
            return None;
        }

        let m = Mat { a: self.d / det, b: -self.b / det, c: -self.c / det, d: self.a / det, tx: 0.0, ty: 0.0 };
        let (x, y) = m.apply(self.tx, self.ty);

        Some(Mat { tx: -x, ty: -y, ..m })
    }

    pub fn around(&self, x: f64, y: f64) -> Mat {
        Mat::shift(x, y).then(self).then(&Mat::shift(-x, -y))
    }

    pub fn then(&self, inner: &Mat) -> Mat {
        Mat {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            tx: self.a * inner.tx + self.c * inner.ty + self.tx,
            ty: self.b * inner.tx + self.d * inner.ty + self.ty,
        }
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.tx, self.b * x + self.d * y + self.ty)
    }

    pub fn mean_scale(&self) -> f64 {
        (self.a * self.d - self.b * self.c).abs().sqrt()
    }

    pub fn skia(&self) -> tiny_skia::Transform {
        tiny_skia::Transform::from_row(self.a as f32, self.b as f32, self.c as f32, self.d as f32, self.tx as f32, self.ty as f32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Bounds {
    pub const EMPTY: Bounds = Bounds { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };

    pub fn from_swf(r: &Rectangle<Twips>) -> Bounds {
        match r.is_valid() {
            true => Bounds { x0: r.x_min.to_pixels(), y0: r.y_min.to_pixels(), x1: r.x_max.to_pixels(), y1: r.y_max.to_pixels() },
            false => Bounds::EMPTY,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn width(&self) -> f64 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f64 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn add(&mut self, x: f64, y: f64) {
        self.x0 = self.x0.min(x);
        self.y0 = self.y0.min(y);
        self.x1 = self.x1.max(x);
        self.y1 = self.y1.max(y);
    }

    pub fn union(&mut self, o: &Bounds) {
        if o.x1 < o.x0 || o.y1 < o.y0 {
            return;
        }

        self.add(o.x0, o.y0);
        self.add(o.x1, o.y1);
    }

    pub fn grow(&self, x: f64, y: f64) -> Bounds {
        Bounds { x0: self.x0 - x, y0: self.y0 - y, x1: self.x1 + x, y1: self.y1 + y }
    }

    pub fn through(&self, m: &Mat) -> Bounds {
        let mut out = Bounds::EMPTY;
        if self.x1 < self.x0 || self.y1 < self.y0 {
            return out;
        }

        for (x, y) in [(self.x0, self.y0), (self.x1, self.y0), (self.x0, self.y1), (self.x1, self.y1)] {
            let (px, py) = m.apply(x, y);
            out.add(px, py);
        }

        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    pub mul: [f32; 4],
    pub add: [f32; 4],
}

impl Tint {
    pub const NONE: Tint = Tint { mul: [1.0; 4], add: [0.0; 4] };

    pub fn from_swf(c: &swf::ColorTransform) -> Tint {
        Tint { mul: c.mult_rgba_normalized(), add: c.add_rgba_normalized() }
    }

    pub fn then(&self, inner: &Tint) -> Tint {
        let mut out = *self;
        for i in 0..4 {
            out.mul[i] = self.mul[i] * inner.mul[i];
            out.add[i] = self.mul[i] * inner.add[i] + self.add[i];
        }

        out
    }

    pub fn apply(&self, c: Color) -> Color {
        let ch = |v: u8, i: usize| ((v as f32 / 255.0 * self.mul[i] + self.add[i]).clamp(0.0, 1.0) * 255.0).round() as u8;

        Color { r: ch(c.r, 0), g: ch(c.g, 1), b: ch(c.b, 2), a: ch(c.a, 3) }
    }
}
