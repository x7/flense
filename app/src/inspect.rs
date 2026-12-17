use egui::{Color32, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use flense_core::document::Kind;
use flense_core::edit::replaceable;
use flense_core::geom::Mat;
use flense_core::place::{Change, Spot};
use flense_core::timeline::Placed;
use flense_core::uses::User;

use crate::app::{Act, Cx};
use crate::canvas::timed;
use crate::glyph;
use crate::grid::picture;
use crate::menus;
use crate::glyph::Glyph;
use crate::session::{Session, View, icon_of, ink_of, noun, script_icon, script_ink};
use crate::theme::{PAD, ROW, SMALL, UI, pick};
use crate::tree::small_pic;
use crate::widgets::{Look, button, clipped, head, icon, list_row, section, size_text, small, title};

pub struct Open {
    layers: bool,
    users: bool,
    needs: bool,
    scripts: bool,
}

impl Default for Open {
    fn default() -> Open {
        Open { layers: true, users: true, needs: true, scripts: true }
    }
}

pub fn show(ui: &mut Ui, cx: &mut Cx, s: &mut Session) {
    let id = match &s.view {
        View::Stage => None,
        View::Char(id) => Some(*id),
        View::All(_) if s.picked.len() == 1 => s.picked.first().copied(),
        View::All(k) => {
            let k = *k;
            head(ui, &cx.th, "Properties");
            hint(ui, cx, s, k);
            return;
        }
        _ => return,
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    head(ui, &cx.th, "Properties");
    egui::ScrollArea::vertical().id_salt(("inspect", id)).auto_shrink([false, false]).show(ui, |ui| {
        match id {
            Some(id) => character(ui, cx, s, id),
            None => file(ui, cx, s),
        }

        if timed(s, id) && !matches!(s.view, View::All(_)) {
            chosen(ui, cx, s, id);
        }

        let button = id.and_then(|i| s.p.doc.chars.get(&i)).is_some_and(|c| c.kind == Kind::Button);
        let listed = button && !matches!(s.view, View::All(_));
        if listed {
            layers(ui, cx, s, id);
        }

        scripts(ui, cx, s, id);
        if let Some(id) = id {
            let needs = s.p.uses.needs_of(id);
            let users = s.p.uses.needed_by(id);
            let mut open = cx.open.needs;
            if !needs.is_empty() && section(ui, &cx.th, "Uses", Some(needs.len()), &mut open) {
                needs.iter().take(200).for_each(|n| link(ui, cx, s, *n));
            }

            cx.open.needs = open;
            let mut open = cx.open.users;
            if section(ui, &cx.th, "Used by", Some(users.len()), &mut open) {
                used_by(ui, cx, s, &users);
            }

            cx.open.users = open;
        }

        ui.add_space(20.0);
    });
}

fn hint(ui: &mut Ui, cx: &Cx, s: &Session, k: Kind) {
    ui.set_min_width(ui.available_width());
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let text = match s.picked.len() {
            0 => format!("Select a {} to see its details", noun(k).to_lowercase()),
            n => {
                let total: usize = s.picked.iter().filter_map(|i| s.sizes.get(i)).sum();

                format!("{n} selected, {}", size_text(total))
            }
        };
        small(ui, text, cx.th.dim);
    });
}

fn pair(ui: &mut Ui, cx: &Cx, name: &str, value: &str) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), Sense::click());
    let left = Rect::from_min_max(pos2(rect.left() + PAD, rect.top()), pos2(rect.left() + 100.0, rect.bottom()));
    clipped(ui, left, name, FontId::proportional(UI - 0.5), cx.th.faint);
    let right = Rect::from_min_max(pos2(left.right() + 4.0, rect.top()), pos2(rect.right() - 10.0, rect.bottom()));
    clipped(ui, right, value, FontId::proportional(UI - 0.5), cx.th.text);
    r.context_menu(|ui| {
        if crate::widgets::item(ui, "Copy", "") {
            ui.ctx().copy_text(value.to_string());
        }
    });
}

fn file(ui: &mut Ui, cx: &mut Cx, s: &mut Session) {
    let th = cx.th;
    let d = s.p.doc.clone();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(PAD);
        title(ui, &th, d.title());
    });
    ui.add_space(5.0);
    let h = &d.header;
    let (w, t) = ((h.stage_size.x_max - h.stage_size.x_min).to_pixels(), (h.stage_size.y_max - h.stage_size.y_min).to_pixels());
    pair(ui, cx, "Stage", &format!("{w} x {t}"));
    pair(ui, cx, "Frame rate", &format!("{} fps", d.fps()));
    pair(ui, cx, "Frames", &h.num_frames.to_string());
    pair(ui, cx, "Flash version", &h.version.to_string());
    pair(ui, cx, "Scripts", pick(d.as3, "ActionScript 3", "ActionScript 1/2"));
    let how = match h.compression {
        swf::Compression::None => "Uncompressed",
        swf::Compression::Zlib => "Zlib",
        swf::Compression::Lzma => "LZMA",
    };
    pair(ui, cx, "Compression", how);
    pair(ui, cx, "Size", &size_text(d.packed_len));
    pair(ui, cx, "Unpacked", &size_text(d.raw_len));
    if let Some(c) = d.background {
        pair(ui, cx, "Background", &format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b));
        let y = ui.cursor().top() - 10.5;
        let at = Rect::from_center_size(pos2(ui.max_rect().right() - 20.0, y), vec2(12.0, 12.0));
        ui.painter().rect(at, 2.0, egui::Color32::from_rgb(c.r, c.g, c.b), Stroke::new(1.0, th.faint), StrokeKind::Inside);
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(PAD);
        if button(ui, &th, None, "Edit properties...", Look::Plain, true).clicked() {
            cx.acts.push(Act::AskHeader);
        }
    });
    ui.add_space(10.0);
}

fn facts(s: &Session, id: u16) -> Vec<(&'static str, String)> {
    let d = &s.p.doc;
    let c = &d.chars[&id];
    let mut out = vec![("Id", id.to_string())];
    if let Some(n) = &c.name {
        let label = match d.as3 {
            true => "Class",
            false => "Export name",
        };
        out.push((label, n.clone()));
    }

    let b = s.p.stage.full_bounds(id);
    if !b.is_empty() && !matches!(c.kind, Kind::Font | Kind::Sound | Kind::Binary) {
        out.push(("Size", format!("{:.1} x {:.1}", b.width(), b.height()).replace(".0", "")));
    }

    match d.parse_char(id) {
        Some(swf::Tag::DefineEditText(t)) => {
            out.extend(t.font_id().map(|f| ("Font", s.name_of(f))));
            out.extend(t.height().map(|h| ("Text size", format!("{}", h.to_pixels()))));
            if !t.variable_name().is_empty() {
                out.push(("Variable", d.text(t.variable_name())));
            }
        }
        Some(swf::Tag::DefineSound(x)) => {
            out.push(("Format", flense_core::export::sound::describe(&x.format)));
            out.push(("Length", format!("{:.2} s", x.num_samples as f64 / x.format.sample_rate.max(1) as f64)));
        }
        _ => {}
    }

    if c.kind == Kind::Sprite {
        out.push(("Frames", s.p.stage.frame_count(Some(id)).to_string()));
    }

    if c.kind == Kind::Image {
        out.extend(d.char_tag(id).and_then(|t| flense_core::bitmap::original(d, t).ok()).map(|(src, _)| ("Stored as", format!("{src:?}").replace("JpegAlpha", "JPEG with alpha").replace("Jpeg", "JPEG"))));
    }

    out.push(("Tag", d.tags[c.tag].name()));
    out.push(("Bytes", size_text(s.sizes.get(&id).copied().unwrap_or(0))));

    out
}

fn character(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: u16) {
    let th = cx.th;
    let kind = match s.p.doc.chars.get(&id) {
        Some(c) => c.kind,
        None => return,
    };
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(PAD);
        title(ui, &th, s.name_of(id));
    });
    ui.add_space(8.0);
    for (n, v) in facts(s, id) {
        pair(ui, cx, n, &v);
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(PAD);
        ui.spacing_mut().item_spacing.x = 6.0;
        if button(ui, &th, glyph::DOWNLOAD, "Export...", Look::Plain, true).clicked() {
            cx.acts.push(Act::Export(vec![id]));
        }

        let can = !replaceable(kind).is_empty();
        if can && button(ui, &th, glyph::UPLOAD, "Replace...", Look::Plain, true).clicked() {
            cx.acts.push(Act::Replace(id));
        }
    });
    ui.add_space(10.0);
    if matches!(kind, Kind::Text | Kind::EditText) {
        text(ui, cx, s, id);
    }
}

fn text(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: u16) {
    let th = cx.th;
    let key = (s.stamp, id);
    if cx.text.0 != key {
        let raw = flense_core::export::batch::text_of(&s.p.stage, id, true);
        *cx.text = (key, raw.clone(), raw);
    }

    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, th.line));
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(PAD);
        let w = ui.available_width() - PAD;
        ui.add(egui::TextEdit::multiline(&mut cx.text.1).desired_width(w).desired_rows(3).margin(egui::Margin::symmetric(7, 6)));
    });
    ui.add_space(8.0);
    let changed = cx.text.1 != cx.text.2;
    ui.horizontal(|ui| {
        ui.add_space(PAD);
        if button(ui, &th, None, "Apply text", pick(changed, Look::Main, Look::Plain), changed).clicked() {
            cx.acts.push(Act::SetText(id, cx.text.1.clone()));
        }

        if changed && button(ui, &th, None, "Reset", Look::Plain, true).clicked() {
            cx.text.1 = cx.text.2.clone();
        }
    });
    ui.add_space(10.0);
}

#[derive(Clone, PartialEq)]
pub struct Form {
    key: (u64, u16, usize),
    name: String,
    at: [f64; 2],
    size: [f64; 2],
    turn: f64,
    skew: f64,
    alpha: f64,
}

impl Form {
    fn of(key: (u64, u16, usize), p: &Placed) -> Form {
        let m = &p.matrix;
        let wide = m.a.hypot(m.b);
        let turn = m.b.atan2(m.a);
        let (sin, cos) = turn.sin_cos();

        Form { key, name: p.name.clone().unwrap_or_default(), at: [m.tx, m.ty], size: [wide * 100.0, (m.d * cos - m.c * sin) * 100.0], turn: turn.to_degrees(), skew: m.c * cos + m.d * sin, alpha: p.tint.mul[3] as f64 * 100.0 }
    }

    fn matrix(&self) -> Mat {
        let (sin, cos) = self.turn.to_radians().sin_cos();
        let (w, h) = (self.size[0] / 100.0, self.size[1] / 100.0);

        Mat { a: w * cos, b: w * sin, c: self.skew * cos - h * sin, d: self.skew * sin + h * cos, tx: self.at[0], ty: self.at[1] }
    }
}

fn chosen(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: Option<u16>) {
    let th = cx.th;
    let frame = s.canvas.frame;
    let hit = s.canvas.chosen.and_then(|d| s.p.stage.shown(id, frame).into_iter().find(|x| x.placed.depth == d));
    let placed = match hit {
        Some(x) => x.placed,
        None => return,
    };
    let key = (s.stamp, placed.depth, frame);
    let old = Form::of(key, &placed);
    let mut form = s.canvas.form.take().filter(|f| f.key == key).unwrap_or_else(|| old.clone());
    let mut done = false;
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, th.line));
    head(ui, &th, &format!("Selected: {}", s.name_of(placed.id)));
    ui.add_space(6.0);
    let mut row = |ui: &mut Ui, name: &str, f: &mut dyn FnMut(&mut Ui) -> Vec<egui::Response>| {
        ui.horizontal(|ui| {
            ui.add_space(PAD);
            ui.allocate_ui(vec2(80.0, 24.0), |ui| {
                ui.set_min_size(vec2(80.0, 24.0));
                crate::widgets::label(ui, name, th.dim);
            });
            done |= f(ui).iter().any(|r| r.lost_focus() || r.drag_stopped());
        });
    };
    row(ui, "Instance", &mut |ui| vec![crate::widgets::field(ui, &th, &mut form.name, "No name", 150.0)]);
    row(ui, "Position", &mut |ui| form.at.iter_mut().map(|v| ui.add(egui::DragValue::new(v).speed(0.5).max_decimals(2))).collect());
    row(ui, "Scale", &mut |ui| form.size.iter_mut().map(|v| ui.add(egui::DragValue::new(v).speed(0.5).max_decimals(1).suffix("%"))).collect());
    row(ui, "Rotation", &mut |ui| vec![ui.add(egui::DragValue::new(&mut form.turn).speed(0.5).max_decimals(1).suffix("\u{b0}"))]);
    row(ui, "Opacity", &mut |ui| vec![ui.add(egui::DragValue::new(&mut form.alpha).speed(0.5).range(0.0..=100.0).max_decimals(0).suffix("%"))]);
    ui.add_space(8.0);
    if done && form != old {
        let solid = form.size.iter().all(|v| v.abs() >= 0.1);
        let moved = (form.at, form.size, form.turn) != (old.at, old.size, old.turn);
        let change = Change {
            name: (form.name != old.name).then(|| form.name.clone()),
            matrix: (moved && solid).then(|| form.matrix()),
            alpha: (form.alpha != old.alpha).then_some(form.alpha / 100.0),
        };
        cx.acts.push(Act::ChangePlaced(Spot { owner: id, frame, depth: placed.depth }, placed.matrix, change));
    }

    s.canvas.form = Some(form);
}

fn layers(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: Option<u16>) {
    let list = s.p.stage.shown(id, s.canvas.frame);
    let mut open = cx.open.layers;
    let shown = section(ui, &cx.th, "Layers in this frame", Some(list.len()), &mut open);
    cx.open.layers = open;
    if !shown {
        return;
    }

    let mut over = None;
    for x in list.iter().rev().take(400) {
        let p = &x.placed;
        if layer(ui, cx, s, p) {
            over = Some(p.depth);
        }
    }

    if over.is_some() {
        s.canvas.hover = over;
    }
}

fn layer(ui: &mut Ui, cx: &mut Cx, s: &mut Session, p: &flense_core::timeline::Placed) -> bool {
    let th = cx.th;
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW + 4.0), Sense::click());
    let on = s.canvas.chosen == Some(p.depth);
    let near = r.hovered() || s.canvas.hover == Some(p.depth);
    if on || near {
        ui.painter().rect_filled(rect, 0.0, pick(on, th.selected, th.hover));
    }

    let off = s.canvas.hidden.contains(&p.depth);
    let eye = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(22.0, 22.0));
    let e = ui.interact(eye, r.id.with("eye"), Sense::click());
    icon(ui.painter(), eye.center(), pick(off, glyph::EYE_OFF, glyph::EYE), pick(e.hovered(), th.text, pick(off, th.dim, th.faint)));
    if e.clicked() {
        match off {
            true => s.canvas.hidden.remove(&p.depth),
            false => s.canvas.hidden.insert(p.depth),
        };
    }

    let pic = Rect::from_center_size(pos2(rect.left() + 43.0, rect.center().y), vec2(22.0, 22.0));
    thumb(ui, cx, s, p.id, pic);
    let name = match &p.name {
        Some(n) => format!("{n}  ({})", s.name_of(p.id)),
        None => s.name_of(p.id),
    };
    let mark = pick(p.clip_depth.is_some(), format!("mask {}", p.depth), p.depth.to_string());
    let room = Rect::from_min_max(pos2(rect.left() + 60.0, rect.top()), pos2(rect.right() - 52.0, rect.bottom()));
    clipped(ui, room, &name, FontId::proportional(UI - 0.5), pick(off, th.faint, th.text));
    ui.painter().text(pos2(rect.right() - 12.0, rect.center().y), egui::Align2::RIGHT_CENTER, mark, FontId::proportional(SMALL), th.faint);
    if r.clicked() {
        s.canvas.chosen = Some(p.depth);
    }

    if r.double_clicked() {
        cx.acts.push(Act::Go(View::Char(p.id)));
    }

    r.context_menu(|ui| menus::character(ui, cx, s, &[p.id]));

    r.hovered()
}

fn thumb(ui: &mut Ui, cx: &mut Cx, s: &Session, id: u16, rect: Rect) {
    let kind = s.p.doc.chars.get(&id).map(|c| c.kind);
    match kind {
        Some(k) if small_pic(k) => picture(ui, cx, s, id, rect),
        Some(k) => icon(ui.painter(), rect.center(), icon_of(k), ink_of(&cx.th, k)),
        None => {}
    }
}

fn link(ui: &mut Ui, cx: &mut Cx, s: &Session, id: u16) {
    let th = cx.th;
    let (rect, r) = list_row(ui, &th, ROW, Sense::click(), false);
    thumb(ui, cx, s, id, Rect::from_center_size(pos2(rect.left() + 23.0, rect.center().y), vec2(20.0, 20.0)));
    let room = Rect::from_min_max(pos2(rect.left() + 40.0, rect.top()), pos2(rect.right() - 10.0, rect.bottom()));
    clipped(ui, room, &s.name_of(id), FontId::proportional(UI - 0.5), th.text);
    if r.clicked() {
        cx.acts.push(Act::Go(View::Char(id)));
    }

    r.context_menu(|ui| menus::character(ui, cx, s, &[id]));
}

fn used_by(ui: &mut Ui, cx: &mut Cx, s: &Session, users: &[User]) {
    for u in users.iter().take(300) {
        match u {
            User::Char(id) => link(ui, cx, s, *id),
            User::Stage => {
                let hit = plain(ui, cx, glyph::TIMELINE, cx.th.ink.plain, "Main timeline");
                if hit {
                    cx.acts.push(Act::Go(View::Stage));
                }
            }
        }
    }

    if users.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            small(ui, "Not placed. Scripts may still attach it.", cx.th.faint);
        });
    }
}

fn plain(ui: &mut Ui, cx: &Cx, ic: Glyph, ink: Color32, text: &str) -> bool {
    let th = cx.th;
    let (rect, r) = list_row(ui, &th, ROW, Sense::click(), false);
    icon(ui.painter(), pos2(rect.left() + 23.0, rect.center().y), ic, ink);
    let room = Rect::from_min_max(pos2(rect.left() + 40.0, rect.top()), pos2(rect.right() - 10.0, rect.bottom()));
    clipped(ui, room, text, FontId::proportional(UI - 0.5), th.text);

    r.clicked()
}

fn scripts(ui: &mut Ui, cx: &mut Cx, s: &Session, id: Option<u16>) {
    let base = id.map(|i| format!("{}/", crate::session::file_stem(&s.p.doc, i)));
    let class = id.and_then(|i| s.p.doc.names.get(&i)).map(|n| n.trim_start_matches("__Packages.").replace('.', "/"));
    let list: Vec<&str> = s.p.scripts.list.iter().map(|x| x.path.as_str()).filter(|p| match &base {
        Some(b) => p.starts_with(b.as_str()) || class.as_deref() == Some(*p),
        None => p.starts_with("frame_"),
    }).collect();
    let mut open = cx.open.scripts;
    if !list.is_empty() && section(ui, &cx.th, "Scripts", Some(list.len()), &mut open) {
        for p in list.iter().take(300) {
            let short = base.as_ref().and_then(|b| p.strip_prefix(b.as_str())).unwrap_or(p);
            let class = class.as_deref() == Some(*p);
            let name = p.rsplit('/').next().unwrap_or(p);
            if plain(ui, cx, script_icon(name, class), script_ink(&cx.th, name, class), short) {
                cx.acts.push(Act::Go(View::Script(p.to_string())));
            }
        }
    }

    cx.open.scripts = open;
}
