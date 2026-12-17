use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use egui::{Align2, FontId, Painter, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use flense_core::place::Spot;
use flense_core::timeline::{Frame, Placed, Timeline};

use crate::app::{Act, Cx};
use crate::canvas::transport;
use crate::glyph;
use crate::menus;
use crate::session::{Session, View, file_stem};
use crate::theme::{SMALL, Theme, UI, blend, pick};
use crate::widgets::{clipped, icon, small};

const CELL: f32 = 11.0;
const LINE: f32 = 21.0;
const RULER: f32 = 22.0;
const BAR: f32 = 30.0;
const NAMES: f32 = 200.0;

struct Span {
    from: usize,
    to: usize,
    id: u16,
    name: Option<String>,
    moves: bool,
    mask: bool,
}

struct Layer {
    depth: u16,
    spans: Vec<Span>,
}

impl Layer {
    fn at(&self, frame: usize) -> Option<&Span> {
        self.spans.iter().find(|x| x.from <= frame && frame <= x.to)
    }
}

#[derive(Default)]
pub struct Strip {
    built: Option<(u64, Option<u16>)>,
    layers: Arc<Vec<Layer>>,
    seen: Option<usize>,
    left: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Labels,
    Scripts,
    Sounds,
}

impl Mark {
    fn name(self) -> &'static str {
        match self {
            Mark::Labels => "Labels",
            Mark::Scripts => "Scripts",
            Mark::Sounds => "Sounds",
        }
    }

    fn on(self, f: &Frame) -> bool {
        match self {
            Mark::Labels => f.label.is_some(),
            Mark::Scripts => !f.scripts.is_empty(),
            Mark::Sounds => !f.sounds.is_empty(),
        }
    }
}

struct Plot<'a> {
    th: Theme,
    body: Rect,
    left: f32,
    top: f32,
    frames: usize,
    marks: Vec<Mark>,
    layers: &'a [Layer],
}

impl Plot<'_> {
    fn x_of(&self, frame: usize) -> f32 {
        self.left + frame as f32 * CELL
    }

    fn row(&self, i: usize) -> Rect {
        Rect::from_min_size(pos2(self.body.left(), self.top + i as f32 * LINE), vec2(self.body.width(), LINE))
    }

    fn row_at(&self, y: f32) -> Option<usize> {
        let i = ((y - self.top) / LINE).floor();

        (i >= 0.0 && y >= self.body.top() + RULER).then_some(i as usize)
    }

    fn layer(&self, row: usize) -> Option<&Layer> {
        row.checked_sub(self.marks.len()).and_then(|i| self.layers.get(i))
    }

    fn frame_at(&self, x: f32) -> usize {
        (((x - self.left) / CELL).floor().max(0.0) as usize).min(self.frames - 1)
    }

    fn rows(&self) -> usize {
        self.layers.len() + self.marks.len()
    }

    fn cells(&self) -> Rect {
        Rect::from_min_max(pos2(self.body.left() + NAMES, self.body.top()), self.body.max)
    }
}

fn add(rows: &mut BTreeMap<u16, Vec<Span>>, last: &mut BTreeMap<u16, Arc<Placed>>, frame: usize, p: &Arc<Placed>) {
    let spans = rows.entry(p.depth).or_default();
    let before = last.insert(p.depth, p.clone());
    let same = before.as_ref().is_some_and(|b| b.id == p.id && b.since == p.since);
    let open = spans.last_mut().filter(|x| same && x.to + 1 == frame);
    if let Some(x) = open {
        x.to = frame;
        x.moves |= before.is_some_and(|b| !Arc::ptr_eq(&b, p));
        return;
    }

    spans.push(Span { from: frame, to: frame, id: p.id, name: p.name.clone(), moves: false, mask: p.clip_depth.is_some() });
}

fn layers_of(tl: &Timeline) -> Vec<Layer> {
    let mut rows = BTreeMap::new();
    let mut last = BTreeMap::new();
    for (i, f) in tl.frames.iter().enumerate() {
        f.placed.iter().for_each(|p| add(&mut rows, &mut last, i, p));
    }

    rows.into_iter().rev().map(|(depth, spans)| Layer { depth, spans }).collect()
}

pub fn show(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: Option<u16>) {
    let th = cx.th;
    let tl = s.p.stage.timeline(id);
    let want = Some((s.stamp, id));
    if s.canvas.strip.built != want {
        let old = std::mem::take(&mut s.canvas.strip);
        s.canvas.strip = Strip { built: want, layers: Arc::new(layers_of(&tl)), ..old };
    }

    let frames = tl.frames.len().max(1);
    egui::Panel::bottom("timeline-bar").exact_size(BAR).frame(egui::Frame::NONE.fill(th.panel)).show(ui, |ui| foot(ui, cx, s, frames));
    let layers = s.canvas.strip.layers.clone();
    let marks: Vec<Mark> = [Mark::Labels, Mark::Scripts, Mark::Sounds].into_iter().filter(|m| tl.frames.iter().any(|f| m.on(f))).collect();
    let size = vec2(NAMES + (frames + 4) as f32 * CELL, RULER + (layers.len() + marks.len()) as f32 * LINE);
    let mut area = egui::ScrollArea::both().id_salt(("timeline", id)).auto_shrink([false, false]);
    if let Some(x) = follow(ui, s) {
        area = area.horizontal_scroll_offset(x);
    }

    let out = area.show(ui, |ui| {
        ui.allocate_exact_size(size.max(ui.available_size()), Sense::click_and_drag())
    });
    let (whole, r) = out.inner;
    s.canvas.strip.left = out.state.clamped_offset().x;
    let plot = Plot { th, body: out.inner_rect, left: whole.left() + NAMES, top: whole.top() + RULER, frames, marks, layers: &layers };
    let p = ui.painter().with_clip_rect(plot.cells());
    cells(&p, &plot, s);
    for (i, m) in plot.marks.iter().enumerate() {
        flags(&p, &plot, &tl, *m, plot.row(i));
    }

    names(ui, cx, s, &plot, &r);
    ruler(ui, &plot, s.canvas.frame);
    label_tip(&plot, &tl, &r);
    point(ui, cx, s, &plot, &r, id);
}

fn follow(ui: &Ui, s: &mut Session) -> Option<f32> {
    let frame = s.canvas.frame;
    let strip = &mut s.canvas.strip;
    if strip.seen == Some(frame) {
        return None;
    }

    strip.seen = Some(frame);
    let x = frame as f32 * CELL;
    let room = ui.available_width() - NAMES - 30.0;
    if x >= strip.left && x <= strip.left + room {
        return None;
    }

    Some((x - room / 4.0).max(0.0))
}

fn foot(ui: &mut Ui, cx: &mut Cx, s: &mut Session, frames: usize) {
    let th = cx.th;
    let fps = s.p.doc.fps();
    ui.horizontal_centered(|ui| {
        ui.add_space(6.0);
        transport(ui, cx, s, frames);
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.add_space(8.0);
        small(ui, format!("{fps} fps"), th.dim);
        small(ui, format!("{:.1} s", s.canvas.frame as f64 / fps.max(0.5)), th.dim);
    });
}

fn cells(p: &Painter, plot: &Plot, s: &Session) {
    let th = plot.th;
    let area = plot.cells();
    p.rect_filled(area, 0.0, th.editor);
    let first = plot.frame_at(area.left());
    let last = plot.frame_at(area.right());
    let low = plot.row(plot.rows()).top().min(area.bottom());
    for f in first..=last {
        let x = plot.x_of(f);
        if f % 5 == 4 {
            p.rect_filled(Rect::from_min_max(pos2(x, area.top()), pos2(x + CELL, low)), 0.0, th.faint.gamma_multiply(0.07));
        }
    }

    for (i, l) in plot.layers.iter().enumerate() {
        let row = plot.row(i + plot.marks.len());
        if row.bottom() < area.top() || row.top() > area.bottom() {
            continue;
        }

        let on = s.canvas.chosen == Some(l.depth);
        l.spans.iter().filter(|x| x.to >= first && x.from <= last).for_each(|x| span(p, plot, row, x, on));
    }

    for i in 0..=plot.rows() {
        p.hline(area.x_range(), plot.row(i).top() - 0.5, Stroke::new(1.0, th.guide));
    }

    let x = plot.x_of(s.canvas.frame);
    p.rect_filled(Rect::from_min_max(pos2(x, area.top()), pos2(x + CELL, area.bottom())), 0.0, th.head.gamma_multiply(0.14));
    p.vline(x + CELL / 2.0, area.y_range(), Stroke::new(1.0, th.head));
}

fn span(p: &Painter, plot: &Plot, row: Rect, x: &Span, on: bool) {
    let th = plot.th;
    let r = Rect::from_min_max(pos2(plot.x_of(x.from), row.top() + 1.0), pos2(plot.x_of(x.to + 1) - 1.0, row.bottom() - 2.0));
    let still = blend(th.editor, th.ink.plain, 0.34);
    let moving = blend(th.editor, th.ink.sprite, 0.42);
    p.rect_filled(r, 2.0, pick(on, blend(th.accent, th.editor, 0.15), pick(x.moves, moving, still)));
    let y = r.center().y;
    p.circle_filled(pos2(r.left() + CELL / 2.0, y), 2.0, th.text);
    if x.moves && x.to > x.from + 1 {
        p.hline(r.left() + CELL..=r.right() - 5.0, y, Stroke::new(1.0, th.dim.gamma_multiply(0.7)));
    }
}

fn flags(p: &Painter, plot: &Plot, tl: &Timeline, mark: Mark, row: Rect) {
    let th = plot.th;
    let area = plot.cells();
    let (first, last) = (plot.frame_at(area.left()), plot.frame_at(area.right()));
    let hits: Vec<usize> = tl.frames.iter().enumerate().filter(|(_, f)| mark.on(f)).map(|(i, _)| i).collect();
    for (n, &i) in hits.iter().enumerate() {
        let next = hits.get(n + 1).copied().unwrap_or(tl.frames.len() + 40);
        if next < first || i > last {
            continue;
        }

        let x = plot.x_of(i);
        let mid = pos2(x + CELL / 2.0, row.center().y);
        match mark {
            Mark::Labels => {
                let text = tl.frames[i].label.clone().unwrap_or_default();
                let room = Rect::from_min_max(pos2(x, row.top()), pos2(plot.x_of(next) - 1.0, row.bottom())).intersect(p.clip_rect());
                p.vline(x + 1.0, row.top() + 2.0..=row.bottom() - 3.0, Stroke::new(2.0, th.head));
                p.with_clip_rect(room).text(pos2(x + 5.0, mid.y), Align2::LEFT_CENTER, text, FontId::proportional(SMALL), th.text);
            }
            Mark::Scripts => {
                p.text(mid, Align2::CENTER_CENTER, "a", FontId::proportional(UI), th.code.kind);
            }
            Mark::Sounds => {
                glyph::paint(p, mid, glyph::SOUND, 11.0, th.ink.sound);
            }
        }
    }
}

fn names(ui: &mut Ui, cx: &Cx, s: &mut Session, plot: &Plot, r: &Response) {
    let th = cx.th;
    let side = Rect::from_min_max(plot.body.min, pos2(plot.body.left() + NAMES, plot.body.bottom()));
    ui.painter().with_clip_rect(side).rect_filled(side, 0.0, th.panel);
    let old = ui.clip_rect();
    ui.set_clip_rect(Rect::from_min_max(side.min + vec2(0.0, RULER), side.max).intersect(old));
    for i in 0..plot.rows() {
        let row = plot.row(i).with_max_x(side.right());
        if row.bottom() < side.top() || row.top() > side.bottom() {
            continue;
        }

        match plot.layer(i) {
            Some(l) => name(ui, &th, s, row, l, r),
            None => {
                clipped(ui, row.with_min_x(row.left() + 28.0), plot.marks[i].name(), FontId::proportional(UI - 0.5), th.dim);
            }
        }

        ui.painter().hline(side.x_range(), row.bottom() - 0.5, Stroke::new(1.0, th.guide));
    }

    ui.set_clip_rect(old);
    ui.painter().vline(side.right() - 0.5, side.y_range(), Stroke::new(1.0, th.line));
}

fn name(ui: &mut Ui, th: &Theme, s: &mut Session, row: Rect, l: &Layer, r: &Response) {
    let on = s.canvas.chosen == Some(l.depth);
    if on || s.canvas.hover == Some(l.depth) {
        ui.painter().rect_filled(row, 0.0, pick(on, th.selected, th.hover));
    }

    let off = s.canvas.hidden.contains(&l.depth);
    let eye = Rect::from_center_size(pos2(row.left() + 14.0, row.center().y), vec2(20.0, LINE));
    let e = ui.interact(eye, r.id.with(("eye", l.depth)), Sense::click());
    icon(ui.painter(), eye.center(), pick(off, glyph::EYE_OFF, glyph::EYE), pick(e.hovered(), th.text, pick(off, th.dim, th.faint)));
    if e.clicked() {
        flip(&mut s.canvas.hidden, l.depth);
    }

    let here = l.at(s.canvas.frame);
    let text = here.or(l.spans.first()).map(|x| x.name.clone().unwrap_or_else(|| s.name_of(x.id))).unwrap_or_default();
    let mask = l.spans.iter().any(|x| x.mask);
    let note = pick(mask, format!("mask {}", l.depth), l.depth.to_string());
    let w = ui.painter().text(pos2(row.right() - 8.0, row.center().y), Align2::RIGHT_CENTER, note, FontId::proportional(SMALL), th.faint).width();
    let fg = pick(off || here.is_none(), th.faint, th.text);
    clipped(ui, Rect::from_min_max(pos2(row.left() + 28.0, row.top()), pos2(row.right() - w - 14.0, row.bottom())), &text, FontId::proportional(UI - 0.5), fg);
}

fn flip(hidden: &mut BTreeSet<u16>, depth: u16) {
    if !hidden.remove(&depth) {
        hidden.insert(depth);
    }
}

fn ruler(ui: &Ui, plot: &Plot, frame: usize) {
    let th = plot.th;
    let bar = Rect::from_min_size(plot.body.min, vec2(plot.body.width(), RULER));
    let p = ui.painter().with_clip_rect(plot.body);
    p.rect_filled(bar, 0.0, th.panel);
    p.hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, th.line));
    let p = p.with_clip_rect(Rect::from_min_max(pos2(bar.left() + NAMES, bar.top()), bar.max));
    for f in plot.frame_at(bar.left() + NAMES)..=plot.frame_at(bar.right()) {
        let x = plot.x_of(f);
        p.vline(x + CELL - 0.5, bar.bottom() - pick(f % 5 == 4, 6.0, 3.0)..=bar.bottom(), Stroke::new(1.0, th.edge));
        if f == 0 || f % 5 == 4 {
            p.text(pos2(x + CELL / 2.0, bar.top() + 9.0), Align2::CENTER_CENTER, f + 1, FontId::proportional(SMALL - 1.0), pick(f == frame, th.text, th.faint));
        }
    }

    let x = plot.x_of(frame);
    let tip = pos2(x + CELL / 2.0, bar.bottom());
    p.add(egui::Shape::convex_polygon(vec![tip - vec2(4.0, 6.0), tip + vec2(4.0, -6.0), tip], th.head, Stroke::NONE));
}

fn label_tip(plot: &Plot, tl: &Timeline, r: &Response) {
    let p = match r.hover_pos().filter(|p| p.x >= plot.cells().left()) {
        Some(p) => p,
        None => return,
    };
    let mark = plot.row_at(p.y).and_then(|i| plot.marks.get(i));
    let frame = plot.frame_at(p.x);
    let label = tl.frames.get(frame).and_then(|f| f.label.as_ref()).filter(|_| mark == Some(&Mark::Labels));
    if let Some(l) = label {
        r.clone().on_hover_text_at_pointer(format!("{l}, frame {}", frame + 1));
    }
}

fn script_at(s: &Session, id: Option<u16>, frame: usize) -> Option<String> {
    let base = id.map(|i| format!("{}/", file_stem(&s.p.doc, i))).unwrap_or_default();
    let want = format!("{base}frame_{}/", frame + 1);

    s.p.scripts.list.iter().find(|x| x.path.starts_with(&want)).map(|x| x.path.clone())
}

fn point(ui: &mut Ui, cx: &mut Cx, s: &mut Session, plot: &Plot, r: &Response, id: Option<u16>) {
    let at = r.interact_pointer_pos().or(r.hover_pos());
    let row = at.and_then(|p| plot.row_at(p.y));
    let layer = row.and_then(|i| plot.layer(i));
    if r.hovered() {
        s.canvas.hover = layer.map(|l| l.depth);
    }

    let target = layer.and_then(|l| l.at(s.canvas.frame).or(l.spans.first())).map(|x| x.id);
    if let Some(t) = target {
        let spot = layer.map(|l| Spot { owner: id, frame: s.canvas.frame, depth: l.depth }).filter(|p| s.p.stage.shown(id, p.frame).iter().any(|x| x.placed.depth == p.depth));
        r.context_menu(|ui| {
            if let Some(p) = &spot {
                menus::placed(ui, cx, s, p);
            }

            menus::character(ui, cx, s, &[t]);
        });
    }

    let p = match at {
        Some(p) => p,
        None => return,
    };
    let in_cells = p.x >= plot.cells().left();
    let start = ui.input(|i| i.pointer.press_origin()).is_none_or(|o| o.x >= plot.cells().left());
    if (r.dragged() && start) || (r.clicked() && in_cells) {
        s.canvas.frame = plot.frame_at(p.x);
        s.canvas.playing = false;
    }

    if r.clicked() || r.secondary_clicked() {
        s.canvas.chosen = layer.map(|l| l.depth);
    }

    if !r.double_clicked() {
        return;
    }

    let script = (in_cells && row.and_then(|i| plot.marks.get(i)) == Some(&Mark::Scripts)).then(|| script_at(s, id, plot.frame_at(p.x))).flatten();
    cx.acts.extend(script.map(|x| Act::Go(View::Script(x))).or(target.map(|t| Act::Go(View::Char(t)))));
}

pub fn height(layers: usize) -> f32 {
    RULER + BAR + 12.0 + (layers as f32 * LINE).clamp(LINE * 2.0, LINE * 6.0)
}
