use egui::{CursorIcon, Pos2, Rect, Shape, Stroke, Ui, pos2, vec2};
use flense_core::geom::{Bounds, Mat};
use flense_core::pick::Shown;
use flense_core::place::Spot;

use crate::app::{Act, Cx};
use crate::canvas::Frame;
use crate::session::Session;

const SPOTS: [(f64, f64); 8] = [(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (1.0, 0.5), (1.0, 1.0), (0.5, 1.0), (0.0, 1.0), (0.0, 0.5)];
const REACH: f32 = 7.0;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Move,
    Scale(usize),
    Turn,
}

#[derive(Clone)]
pub struct Grip {
    depth: u16,
    mode: Mode,
    from: (f64, f64),
    base: Mat,
    size: Bounds,
    pub by: Mat,
}

impl Grip {
    pub fn nudge(&self) -> (u16, Mat) {
        (self.depth, self.by)
    }
}

fn at(b: &Bounds, (u, v): (f64, f64)) -> (f64, f64) {
    (b.x0 + b.width() * u, b.y0 + b.height() * v)
}

fn dot(f: &Frame, m: &Mat, b: &Bounds, spot: (f64, f64)) -> Pos2 {
    let (x, y) = at(b, spot);
    let (x, y) = m.apply(x, y);

    f.to_screen(x, y)
}

fn mode_at(f: &Frame, m: &Mat, b: &Bounds, p: Pos2) -> Option<Mode> {
    let dots: Vec<Pos2> = SPOTS.iter().map(|s| dot(f, m, b, *s)).collect();
    let near = dots.iter().position(|d| d.distance(p) <= REACH);
    if let Some(i) = near {
        return Some(Mode::Scale(i));
    }

    let mid = dot(f, m, b, (0.5, 0.5));
    let outside = |i: usize| dots[i].distance(p) <= REACH * 3.0 && p.distance(mid) > dots[i].distance(mid);

    [0, 2, 4, 6].into_iter().any(outside).then_some(Mode::Turn)
}

fn cursor(mode: Mode, f: &Frame, m: &Mat, b: &Bounds) -> CursorIcon {
    let i = match mode {
        Mode::Move => return CursorIcon::Move,
        Mode::Turn => return CursorIcon::Alias,
        Mode::Scale(i) => i,
    };
    let d = dot(f, m, b, SPOTS[i]) - dot(f, m, b, (0.5, 0.5));
    let turn = (d.y.atan2(d.x).to_degrees() + 180.0 + 22.5) / 45.0;

    [CursorIcon::ResizeHorizontal, CursorIcon::ResizeNwSe, CursorIcon::ResizeVertical, CursorIcon::ResizeNeSw][turn as usize % 4]
}

fn scaled(g: &Grip, i: usize, to: (f64, f64), even: bool) -> Option<Mat> {
    let back = g.base.inverse()?;
    let (u, v) = SPOTS[i];
    let hold = at(&g.size, (1.0 - u, 1.0 - v));
    let grab = at(&g.size, (u, v));
    let (px, py) = back.apply(to.0, to.1);
    let part = |free: bool, p: f64, h: f64, g: f64| match free && (g - h).abs() > 1e-6 {
        true => (p - h) / (g - h),
        false => 1.0,
    };
    let (mut sx, mut sy) = (part(u != 0.5, px, hold.0, grab.0), part(v != 0.5, py, hold.1, grab.1));
    if even && u != 0.5 && v != 0.5 {
        let k = match sx.abs() > sy.abs() {
            true => sx,
            false => sy,
        };
        (sx, sy) = (k, k);
    }

    let floor = |s: f64| match s.abs() < 0.01 {
        true => 0.01,
        false => s,
    };

    Some(g.base.then(&Mat::scale(floor(sx), floor(sy)).around(hold.0, hold.1)).then(&back))
}

fn turned(g: &Grip, to: (f64, f64), snap: bool) -> Mat {
    let (mx, my) = at(&g.size, (0.5, 0.5));
    let (cx, cy) = g.base.apply(mx, my);
    let angle = |p: (f64, f64)| (p.1 - cy).atan2(p.0 - cx);
    let mut a = angle(to) - angle(g.from);
    if snap {
        let step = std::f64::consts::PI / 12.0;
        a = (a / step).round() * step;
    }

    Mat { a: a.cos(), b: a.sin(), c: -a.sin(), d: a.cos(), tx: 0.0, ty: 0.0 }.around(cx, cy)
}

fn shifted(g: &Grip, to: (f64, f64), straight: bool) -> Mat {
    let (mut dx, mut dy) = (to.0 - g.from.0, to.1 - g.from.1);
    if straight && dx.abs() > dy.abs() {
        dy = 0.0;
    }

    if straight && dy != 0.0 {
        dx = 0.0;
    }

    let tw = |v: f64| (v * 20.0).round() / 20.0;

    Mat::shift(tw(dx), tw(dy))
}

pub fn inner_size(s: &Session, x: &Shown) -> Bounds {
    s.p.stage.char_bounds(x.placed.id, x.age)
}

pub fn drag(ui: &Ui, cx: &mut Cx, s: &mut Session, f: &Frame, r: &egui::Response, owner: Option<u16>, list: &[Shown]) {
    let press = ui.input(|i| i.pointer.press_origin());
    if r.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = press
    {
        s.canvas.grip = begin(s, f, p, list);
        s.canvas.playing &= s.canvas.grip.is_none();
    }

    let shift = ui.input(|i| i.modifiers.shift);
    let to = r.interact_pointer_pos().map(|p| f.to_doc(p));
    if let (Some(g), Some(to)) = (s.canvas.grip.as_mut(), to) {
        g.by = match g.mode {
            Mode::Move => shifted(g, to, shift),
            Mode::Scale(i) => scaled(g, i, to, shift).unwrap_or(g.by),
            Mode::Turn => turned(g, to, shift),
        };
        ui.ctx().set_cursor_icon(cursor(g.mode, f, &g.by.then(&g.base), &g.size));
    }

    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        s.canvas.grip = None;
    }

    if r.drag_stopped()
        && let Some(g) = s.canvas.grip.take().filter(|g| g.by != Mat::IDENTITY)
    {
        cx.acts.push(Act::MovePlaced(Spot { owner, frame: s.canvas.frame, depth: g.depth }, g.by));
    }
}

fn begin(s: &mut Session, f: &Frame, p: Pos2, list: &[Shown]) -> Option<Grip> {
    let find = |d: Option<u16>| list.iter().find(|x| Some(x.placed.depth) == d);
    let chosen = find(s.canvas.chosen).map(|x| (x, inner_size(s, x)));
    let held = chosen.and_then(|(x, b)| mode_at(f, &x.placed.matrix, &b, p).map(|m| (x, b, m)));
    let (x, size, mode) = match held {
        Some(h) => h,
        None => {
            let (px, py) = f.to_doc(p);
            let hit = s.p.stage.hit(Some(s.canvas.owner).flatten(), s.canvas.frame, px, py, f.zoom, &s.canvas.hidden);
            let x = find(hit)?;

            (x, inner_size(s, x), Mode::Move)
        }
    };
    s.canvas.chosen = Some(x.placed.depth);

    Some(Grip { depth: x.placed.depth, mode, from: f.to_doc(p), base: x.placed.matrix, size, by: Mat::IDENTITY })
}

pub fn outline(ui: &Ui, cx: &Cx, s: &Session, f: &Frame, r: &egui::Response, x: &Shown, handles: bool) -> Rect {
    let b = inner_size(s, x);
    let live = s.canvas.grip.as_ref().filter(|g| g.depth == x.placed.depth).map(|g| g.by).unwrap_or(Mat::IDENTITY);
    let m = live.then(&x.placed.matrix);
    let dots: Vec<Pos2> = SPOTS.iter().map(|p| dot(f, &m, &b, *p)).collect();
    let p = ui.painter().with_clip_rect(f.rect);
    let ring = vec![dots[0], dots[2], dots[4], dots[6]];
    p.add(Shape::closed_line(ring.clone(), Stroke::new(1.0, cx.th.accent)));
    if handles {
        for d in &dots {
            p.rect(Rect::from_center_size(*d, vec2(7.0, 7.0)), 0.0, egui::Color32::WHITE, Stroke::new(1.0, cx.th.accent), egui::StrokeKind::Inside);
        }
    }

    let idle = s.canvas.grip.is_none() && handles;
    if let Some(mode) = r.hover_pos().filter(|_| idle).and_then(|h| mode_at(f, &m, &b, h)) {
        ui.ctx().set_cursor_icon(cursor(mode, f, &m, &b));
    }

    let start = pos2(f32::MAX, f32::MAX);
    let low = ring.iter().fold(start, |a, p| a.min(*p));
    let high = ring.iter().fold(pos2(f32::MIN, f32::MIN), |a, p| a.max(*p));

    Rect::from_min_max(low, high)
}

pub fn keys(ui: &Ui, cx: &mut Cx, s: &Session, owner: Option<u16>, list: &[Shown]) {
    let spot = match s.canvas.chosen.filter(|d| list.iter().any(|x| x.placed.depth == *d)) {
        Some(depth) => Spot { owner, frame: s.canvas.frame, depth },
        None => return,
    };
    if ui.ctx().memory(|m| m.focused().is_some()) {
        return;
    }

    let shift = ui.input(|i| i.modifiers.shift);
    let step = match shift {
        true => 10.0,
        false => 1.0,
    };
    let mods = match shift {
        true => egui::Modifiers::SHIFT,
        false => egui::Modifiers::NONE,
    };
    for (key, x, y) in [(egui::Key::ArrowLeft, -step, 0.0), (egui::Key::ArrowRight, step, 0.0), (egui::Key::ArrowUp, 0.0, -step), (egui::Key::ArrowDown, 0.0, step)] {
        let n = ui.input_mut(|i| i.count_and_consume_key(mods, key)) as f64;
        if n > 0.0 {
            cx.acts.push(Act::MovePlaced(spot, Mat::shift(x * n, y * n)));
        }
    }

    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)) {
        cx.acts.push(Act::RemovePlaced(spot));
    }
}
