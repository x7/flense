use std::collections::BTreeSet;

use egui::{Align2, Color32, CursorIcon, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use flense_core::document::Kind;
use flense_core::geom::Bounds;
use flense_core::place::Spot;

use crate::app::{Act, Cx};
use crate::crumbs;
use crate::glyph;
use crate::grip::{self, Grip};
use crate::inspect::Form;
use crate::menus;
use crate::session::{Session, View};
use crate::theme::{CTRL, HEAD, SMALL, UI, pick, strong};
use crate::timeline;
use crate::widgets::{Look, button, checker, combo, small, toggle_row, tool, width_of};
use crate::work::{Ask, Painted};

pub struct Canvas {
    center: (f64, f64),
    pub zoom: f64,
    fitted: bool,
    pub frame: usize,
    pub playing: bool,
    clock: f64,
    pub hidden: BTreeSet<u16>,
    pub chosen: Option<u16>,
    pub hover: Option<u16>,
    painted: Option<Painted>,
    probe: Option<(i64, i64)>,
    pub strip: timeline::Strip,
    pub grip: Option<Grip>,
    pub owner: Option<u16>,
    pub form: Option<Form>,
    framed: Option<((f64, f64), f64, egui::Vec2)>,
}

impl Default for Canvas {
    fn default() -> Canvas {
        Canvas { center: (0.0, 0.0), zoom: 1.0, fitted: false, frame: 0, playing: false, clock: 0.0, hidden: BTreeSet::new(), chosen: None, hover: None, painted: None, probe: None, strip: timeline::Strip::default(), grip: None, owner: None, form: None, framed: None }
    }
}

pub struct Frame {
    pub rect: Rect,
    center: (f64, f64),
    pub zoom: f64,
}

impl Frame {
    pub fn to_doc(&self, p: Pos2) -> (f64, f64) {
        let d = p - self.rect.center();

        (self.center.0 + d.x as f64 / self.zoom, self.center.1 + d.y as f64 / self.zoom)
    }

    pub fn to_screen(&self, x: f64, y: f64) -> Pos2 {
        self.rect.center() + vec2(((x - self.center.0) * self.zoom) as f32, ((y - self.center.1) * self.zoom) as f32)
    }

    fn rect_of(&self, b: &Bounds) -> Rect {
        Rect::from_min_max(self.to_screen(b.x0, b.y0), self.to_screen(b.x1, b.y1))
    }
}

impl Canvas {
    pub fn reset(&mut self) {
        *self = Canvas::default();
    }

    fn fit(&mut self, b: &Bounds, rect: Rect) {
        self.fitted = true;
        if b.is_empty() {
            return;
        }

        let room = (rect.width() as f64 - 64.0, rect.height() as f64 - 64.0);
        self.center = ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0);
        self.zoom = (room.0 / b.width().max(0.5)).min(room.1 / b.height().max(0.5)).clamp(0.02, 8.0);
        self.framed = Some((self.center, self.zoom, rect.size()));
    }

    fn untouched(&self, size: egui::Vec2) -> bool {
        self.framed.is_some_and(|(c, z, was)| c == self.center && z == self.zoom && was != size)
    }

    fn scale(&mut self, by: f64, at: (f64, f64)) {
        let next = (self.zoom * by).clamp(0.02, 64.0);
        let k = self.zoom / next;
        self.center = (at.0 + (self.center.0 - at.0) * k, at.1 + (self.center.1 - at.1) * k);
        self.zoom = next;
    }
}

pub fn stage_bounds(s: &Session, id: Option<u16>) -> Bounds {
    match id {
        Some(id) => s.p.stage.full_bounds(id),
        None => Bounds::from_swf(&s.p.doc.header.stage_size),
    }
}

pub fn show(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: Option<u16>) {
    let th = cx.th;
    let frames = s.p.stage.frame_count(id);
    let kind = id.and_then(|i| s.p.doc.chars.get(&i)).map(|c| c.kind);
    crumbs::bar(ui, cx, s, |ui, cx, s| tools(ui, cx, s, id));
    if timed(s, id) {
        let frame = egui::Frame::NONE.fill(th.panel);
        egui::Panel::bottom("timeline").resizable(true).default_size(timeline::height(6)).size_range(90.0..=460.0).frame(frame).show(ui, |ui| timeline::show(ui, cx, s, id));
    }

    if matches!(kind, Some(Kind::Morph | Kind::Video)) {
        egui::Panel::bottom("morph-bar").exact_size(HEAD).frame(egui::Frame::NONE.fill(th.panel)).show(ui, |ui| morph_bar(ui, cx, s, frames));
    }

    let rect = ui.available_rect_before_wrap();
    let r = ui.allocate_rect(rect, Sense::click_and_drag());
    if !s.canvas.fitted || s.canvas.untouched(rect.size()) {
        let b = stage_bounds(s, id);
        s.canvas.fit(&b, rect);
    }

    s.canvas.owner = id;
    if timed(s, id) {
        let list = s.p.stage.shown(id, s.canvas.frame);
        let f = Frame { rect, center: s.canvas.center, zoom: s.canvas.zoom };
        grip::keys(ui, cx, s, id, &list);
        grip::drag(ui, cx, s, &f, &r, id, &list);
        dropped(ui, cx, s, &f, &r, id);
    }

    let all = stage_bounds(s, id);
    steer(ui, s, &r, frames, &all);
    let f = Frame { rect, center: s.canvas.center, zoom: s.canvas.zoom };
    backdrop(ui, cx, s, &f, id);
    content(ui, cx, s, &f, id);
    if s.p.stage.has_list(id) {
        pointing(ui, cx, s, &f, &r, id);
    }

    if id.is_none() && !s.canvas.playing && s.p.stage.shown(None, s.canvas.frame).is_empty() {
        empty_note(ui, cx, s, rect);
    }

    if let Some(c) = id.filter(|_| !s.p.stage.has_list(id)) {
        r.context_menu(|ui| menus::character(ui, cx, s, &[c]));
    }
}

fn empty_note(ui: &mut Ui, cx: &mut Cx, s: &Session, rect: Rect) {
    let bare = s.p.stage.timeline(None).frames.iter().all(|f| f.placed.is_empty());
    let scripted = bare && !s.p.scripts.list.is_empty();
    let head = pick(bare, "The main timeline is empty", "This frame is empty");
    let more = pick(scripted, "Anything you see when it plays is added by its scripts.", "Nothing is placed on the stage here.");
    let back = s.p.doc.background.map(|c| c.r as u32 + c.g as u32 + c.b as u32).unwrap_or(765);
    let ink = Color32::from_gray(pick(back > 380, 0x55, 0xc8));
    let at = rect.center();
    let p = ui.painter().with_clip_rect(rect);
    p.text(at - vec2(0.0, 26.0), Align2::CENTER_CENTER, head, strong(UI), ink);
    p.text(at - vec2(0.0, 7.0), Align2::CENTER_CENTER, more, FontId::proportional(UI), ink);
    if !s.p.doc.chars.values().any(|c| c.kind == Kind::Sprite) {
        return;
    }

    let text = "Browse sprites";
    let w = width_of(ui, text, FontId::proportional(UI)) + 24.0;
    let spot = Rect::from_center_size(at + vec2(0.0, 24.0), vec2(w, CTRL));
    let go = ui.scope_builder(egui::UiBuilder::new().max_rect(spot), |ui| button(ui, &cx.th, None, text, Look::Plain, true)).inner;
    if go.clicked() {
        cx.acts.push(Act::Go(View::All(Kind::Sprite)));
    }
}

fn dropped(ui: &Ui, cx: &mut Cx, s: &Session, f: &Frame, r: &egui::Response, id: Option<u16>) {
    if r.dnd_hover_payload::<u16>().is_some() {
        ui.painter().rect_stroke(f.rect, 0.0, Stroke::new(2.0, cx.th.accent), StrokeKind::Inside);
    }

    let at = ui.input(|i| i.pointer.interact_pos()).map(|p| f.to_doc(p));
    if let (Some(c), Some((x, y))) = (r.dnd_release_payload::<u16>(), at) {
        cx.acts.push(Act::Place { owner: id, frame: s.canvas.frame, id: *c, at: (x, y) });
    }
}

fn pan(c: &mut Canvas, d: egui::Vec2, all: &Bounds, view: Rect) {
    let room = (view.width() as f64 / c.zoom, view.height() as f64 / c.zoom);
    let hold = |now: f64, by: f32, low: f64, high: f64, room: f64| {
        let slack = (high - low) / 2.0 + 32.0 / c.zoom - room / 2.0;
        if slack <= 0.0 {
            return now;
        }

        let mid = (low + high) / 2.0;
        let next = now - by as f64 / c.zoom;

        next.clamp((mid - slack).min(now), (mid + slack).max(now))
    };
    c.center = (hold(c.center.0, d.x, all.x0, all.x1, room.0), hold(c.center.1, d.y, all.y0, all.y1, room.1));
}

fn steer(ui: &mut Ui, s: &mut Session, r: &egui::Response, frames: usize, all: &Bounds) {
    let c = &mut s.canvas;
    let at = Frame { rect: r.rect, center: c.center, zoom: c.zoom };
    if r.dragged() && c.grip.is_none() {
        let was = c.center;
        pan(c, r.drag_delta(), all, r.rect);
        if c.center != was {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
    }

    if let Some(p) = r.hover_pos() {
        let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
        let by = (scroll as f64 * 0.0035).exp() * pinch as f64;
        if (by - 1.0).abs() > 1e-4 {
            c.scale(by, at.to_doc(p));
        }
    }

    if c.playing && frames > 1 {
        c.clock += ui.input(|i| i.stable_dt).min(0.25) as f64;
        let step = 1.0 / s.p.doc.fps().max(0.5);
        while c.clock >= step {
            c.clock -= step;
            c.frame = (c.frame + 1) % frames;
        }

        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((step - c.clock).max(0.001)));
    }

    if ui.ctx().memory(|m| m.focused().is_some()) {
        return;
    }

    let hit = |k: Key| ui.input(|i| i.key_pressed(k) && i.modifiers.is_none());
    if hit(Key::Space) {
        c.playing = !c.playing && frames > 1;
    }

    let move_to = match (hit(Key::ArrowRight) || hit(Key::Period), hit(Key::ArrowLeft) || hit(Key::Comma)) {
        (true, _) => Some((c.frame + 1) % frames),
        (_, true) => Some((c.frame + frames - 1) % frames),
        _ => None,
    };
    if let Some(n) = move_to {
        c.frame = n;
        c.playing = false;
    }

    if hit(Key::Num0) {
        c.fitted = false;
    }

    if hit(Key::Num1) {
        c.zoom = 1.0;
    }

    if hit(Key::Plus) || hit(Key::Equals) {
        c.scale(1.25, c.center);
    }

    if hit(Key::Minus) {
        c.scale(0.8, c.center);
    }
}

fn backdrop(ui: &Ui, cx: &Cx, s: &Session, f: &Frame, id: Option<u16>) {
    let th = cx.th;
    let p = ui.painter().with_clip_rect(f.rect);
    let file = s.p.doc.background.map(|c| Color32::from_rgb(c.r, c.g, c.b)).unwrap_or(Color32::WHITE);
    if id.is_none() {
        p.rect_filled(f.rect, 0.0, th.stage);
        p.rect_filled(f.rect_of(&stage_bounds(s, None)), 0.0, file);
        return;
    }

    match cx.settings.backdrop {
        1 => {
            p.rect_filled(f.rect, 0.0, file);
        }
        2 => {
            p.rect_filled(f.rect, 0.0, th.stage);
        }
        _ => checker(&p, f.rect, &th),
    }
}

fn content(ui: &Ui, cx: &mut Cx, s: &mut Session, f: &Frame, id: Option<u16>) {
    let ppp = ui.ctx().pixels_per_point() as f64;
    let dense = f.zoom * ppp;
    let size = ((f.rect.width() as f64 * ppp).round(), (f.rect.height() as f64 * ppp).round());
    let start = f.to_doc(f.rect.min);
    let snap = |v: f64| (v * dense).round() / dense;
    let (x0, y0) = (snap(start.0), snap(start.1));
    let view = Bounds { x0, y0, x1: x0 + size.0 / dense, y1: y0 + size.1 / dense };
    cx.painter.ask(&s.p.stage, Ask { stamp: s.stamp, id, frame: s.canvas.frame, view, zoom: dense, hidden: s.canvas.hidden.clone(), nudge: s.canvas.grip.as_ref().map(Grip::nudge) });
    if let Some(p) = cx.painter.take(ui.ctx()) {
        s.canvas.painted = Some(p);
    }

    let fresh = s.canvas.painted.as_ref().filter(|p| p.ask.id == id);
    if let Some((p, t)) = fresh.and_then(|p| p.tex.as_ref().map(|t| (p, t))) {
        let size = t.resolution_vec2();
        let min = f.to_screen(p.ask.view.x0, p.ask.view.y0);
        let k = (f.zoom / p.ask.zoom) as f32;
        let near = |v: f32| (v * ppp as f32).round() / ppp as f32;
        let at = Rect::from_min_size(pos2(near(min.x), near(min.y)), size * k);
        ui.painter().with_clip_rect(f.rect).image(t.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }

    if id.is_none() {
        let edge = f.rect_of(&stage_bounds(s, None));
        ui.painter().with_clip_rect(f.rect).rect_stroke(edge, 0.0, Stroke::new(1.0, cx.th.line), StrokeKind::Outside);
    }
}

fn pointing(ui: &mut Ui, cx: &mut Cx, s: &mut Session, f: &Frame, r: &egui::Response, id: Option<u16>) {
    let over = r.hover_pos().filter(|_| !r.dragged());
    let cell = over.map(|p| f.to_doc(p)).map(|(x, y)| ((x * f.zoom) as i64, (y * f.zoom) as i64));
    if cell != s.canvas.probe && !s.canvas.playing {
        s.canvas.probe = cell;
        s.canvas.hover = over.and_then(|p| {
            let (x, y) = f.to_doc(p);

            s.p.stage.hit(id, s.canvas.frame, x, y, f.zoom, &s.canvas.hidden)
        });
    }

    if r.clicked() || r.secondary_clicked() {
        s.canvas.chosen = s.canvas.hover;
    }

    let list = s.p.stage.shown(id, s.canvas.frame);
    let find = |d: Option<u16>| list.iter().find(|x| Some(x.placed.depth) == d);
    if let Some(x) = find(s.canvas.hover).filter(|_| over.is_some()) {
        if r.double_clicked() {
            cx.acts.push(Act::Go(View::Char(x.placed.id)));
        }
    }

    let p = ui.painter().with_clip_rect(f.rect);
    let chosen = find(s.canvas.chosen);
    if let Some(x) = find(s.canvas.hover).filter(|_| s.canvas.hover != s.canvas.chosen) {
        p.rect_stroke(f.rect_of(&s.p.stage.shown_bounds(x)), 0.0, Stroke::new(1.0, cx.th.accent), StrokeKind::Outside);
    }

    if let Some(x) = chosen {
        let b = grip::outline(ui, cx, s, f, r, x, timed(s, id));
        let text = x.placed.name.clone().unwrap_or_else(|| s.name_of(x.placed.id));
        let w = width_of(ui, &text, FontId::proportional(SMALL)) + 10.0;
        let tag = Rect::from_min_size(pos2(b.left() - 2.0, (b.top() - 26.0).max(f.rect.top())), vec2(w, 18.0));
        p.rect_filled(tag, 2.0, cx.th.accent);
        p.text(tag.center(), Align2::CENTER_CENTER, text, FontId::proportional(SMALL), cx.th.on_accent);
        let target = x.placed.id;
        let spot = Spot { owner: id, frame: s.canvas.frame, depth: x.placed.depth };
        let editable = timed(s, id);
        r.context_menu(|ui| {
            if editable {
                menus::placed(ui, cx, s, &spot);
            }

            menus::character(ui, cx, s, &[target]);
        });
    }
}

fn backdrop_name(b: u8) -> String {
    match b {
        1 => "File colour",
        2 => "Plain",
        _ => "Checkerboard",
    }.into()
}

pub fn timed(s: &Session, id: Option<u16>) -> bool {
    let kind = id.and_then(|i| s.p.doc.chars.get(&i)).map(|c| c.kind);

    matches!(kind, None | Some(Kind::Sprite))
}

fn tools(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: Option<u16>) {
    let th = cx.th;
    if tool(ui, &th, glyph::MAXIMIZE, "Fit to window (0)", true, false).clicked() {
        s.canvas.fitted = false;
    }

    if tool(ui, &th, glyph::PLUS, "Zoom in (+)", true, false).clicked() {
        s.canvas.scale(1.25, s.canvas.center);
    }

    let (rect, r) = ui.allocate_exact_size(vec2(42.0, CTRL), Sense::click());
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("{:.0}%", s.canvas.zoom * 100.0), FontId::proportional(UI - 0.5), pick(r.hovered(), th.text, th.dim));
    if r.on_hover_text("Actual size (1)").clicked() {
        s.canvas.zoom = 1.0;
    }

    if tool(ui, &th, glyph::MINUS, "Zoom out (-)", true, false).clicked() {
        s.canvas.scale(0.8, s.canvas.center);
    }

    ui.add_space(4.0);
    if id.is_some() && combo(ui, "backdrop", &mut cx.settings.backdrop, &[0, 1, 2], backdrop_name, 122.0) {
        cx.settings.save();
    }

    let kind = id.and_then(|i| s.p.doc.chars.get(&i)).map(|c| c.kind);
    if kind == Some(Kind::Button) {
        ui.add_space(4.0);
        toggle_row(ui, &th, &mut s.canvas.frame, &[(0, "Up"), (1, "Over"), (2, "Down"), (3, "Hit area")]);
    }
}

fn morph_bar(ui: &mut Ui, cx: &mut Cx, s: &mut Session, frames: usize) {
    ui.horizontal_centered(|ui| {
        ui.add_space(6.0);
        transport(ui, cx, s, frames);
        let room = ui.available_width() - 12.0;
        scrub(ui, cx, s, frames, room);
    });
}

pub fn transport(ui: &mut Ui, cx: &mut Cx, s: &mut Session, frames: usize) {
    let th = cx.th;
    let many = frames > 1;
    let c = &mut s.canvas;
    ui.spacing_mut().item_spacing.x = 2.0;
    if tool(ui, &th, glyph::SKIP_BACK, "Previous frame (Left)", many, false).clicked() {
        c.frame = (c.frame + frames - 1) % frames;
        c.playing = false;
    }

    let (ic, tip) = pick(c.playing, (glyph::PAUSE, "Pause (Space)"), (glyph::PLAY, "Play (Space)"));
    if tool(ui, &th, ic, tip, many, c.playing).clicked() {
        c.playing = !c.playing;
        c.clock = 0.0;
    }

    if tool(ui, &th, glyph::SKIP_FORWARD, "Next frame (Right)", many, false).clicked() {
        c.frame = (c.frame + 1) % frames;
        c.playing = false;
    }

    ui.spacing_mut().item_spacing.x = 6.0;
    let mut n = c.frame + 1;
    if ui.add(egui::DragValue::new(&mut n).range(1..=frames)).changed() {
        c.frame = n.clamp(1, frames) - 1;
        c.playing = false;
    }

    small(ui, format!("of {frames}"), th.dim);
}

fn scrub(ui: &mut Ui, cx: &Cx, s: &mut Session, frames: usize, width: f32) {
    let th = cx.th;
    let (rect, r) = ui.allocate_exact_size(vec2(width.max(20.0), CTRL), Sense::click_and_drag());
    let track = rect.shrink2(vec2(5.0, 10.5));
    let x = track.left() + track.width() * s.canvas.frame as f32 / (frames - 1).max(1) as f32;
    ui.painter().rect_filled(track, 1.5, th.pressed);
    ui.painter().rect_filled(track.with_max_x(x), 1.5, th.head.gamma_multiply(0.6));
    ui.painter().rect_filled(Rect::from_center_size(pos2(x, rect.center().y), vec2(4.0, 14.0)), 1.5, th.head);
    if let Some(p) = r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked()) {
        let k = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
        s.canvas.frame = (k * (frames - 1) as f32).round() as usize;
        s.canvas.playing = false;
    }
}
