use std::collections::BTreeSet;

use egui::{Align2, Color32, FontId, Layout, Rect, Sense, Ui, pos2, vec2};
use flense_core::script::index::Spot;

use crate::app::{Act, Cx};
use crate::glyph::{self, Glyph};
use crate::session::{Session, View, icon_of, ink_of, plural, script_icon, script_ink};
use crate::theme::{HEAD, SMALL, Theme, UI, pick, strong};
use crate::widgets::{clipped, count_text, icon, item, rule, tool, width_of};

const STEP: f32 = 14.0;

enum Go {
    Nowhere,
    View(View),
    Package(String),
}

struct Crumb {
    text: String,
    icon: Option<(Glyph, Color32)>,
    go: Go,
}

impl Crumb {
    fn new(text: impl Into<String>, icon: Option<(Glyph, Color32)>, go: Go) -> Crumb {
        Crumb { text: text.into(), icon, go }
    }

    fn font(&self, last: bool) -> FontId {
        pick(last, strong(UI), FontId::proportional(UI))
    }

    fn width(&self, ui: &Ui, last: bool) -> f32 {
        width_of(ui, &self.text, self.font(last)) + pick(self.icon.is_some(), 22.0, 0.0) + 8.0
    }
}

fn of_script(th: &Theme, s: &Session, path: &str) -> Vec<Crumb> {
    let mut parts: Vec<&str> = path.split('/').collect();
    let last = parts.pop().unwrap_or(path);
    let mut out: Vec<Crumb> = parts.iter().enumerate().map(|(i, p)| Crumb::new(*p, None, Go::Package(parts[..=i].join("/")))).collect();
    let class = s.script(path).is_some_and(|x| matches!(x.spot, Spot::Class { .. }));
    out.push(Crumb::new(last, Some((script_icon(last, class), script_ink(th, last, class))), Go::Nowhere));

    out
}

fn trail(th: &Theme, s: &Session) -> (Vec<Crumb>, String) {
    match &s.view {
        View::Stage => (vec![Crumb::new("Main timeline", Some((glyph::TIMELINE, th.ink.plain)), Go::Nowhere)], String::new()),
        View::Tags => (vec![Crumb::new("All tags", Some((glyph::TAGS, th.ink.plain)), Go::Nowhere)], count_text(s.p.doc.tags.len())),
        View::All(k) => {
            let n = s.p.doc.chars.values().filter(|c| c.kind == *k && !crate::tree::holder(c)).count();

            (vec![Crumb::new(plural(*k), Some((icon_of(*k), ink_of(th, *k))), Go::Nowhere)], count_text(n))
        }
        View::Script(path) => (of_script(th, s, path), String::new()),
        View::Char(id) => {
            let name = Crumb::new(s.name_of(*id), None, Go::Nowhere);
            let note = pick(name.text.ends_with(&format!(" {id}")), String::new(), format!("#{id}"));
            let kind = s.p.doc.chars.get(id).map(|c| Crumb::new(plural(c.kind), Some((icon_of(c.kind), ink_of(th, c.kind))), Go::View(View::All(c.kind))));

            (kind.into_iter().chain([name]).collect(), note)
        }
    }
}

fn inside(s: &Session, package: &str) -> (Vec<String>, BTreeSet<String>) {
    let base = format!("{package}/");
    let rest = s.p.scripts.list.iter().filter_map(|x| x.path.strip_prefix(&base));
    let (deep, own): (Vec<&str>, Vec<&str>) = rest.partition(|r| r.contains('/'));
    let mut own: Vec<String> = own.into_iter().map(String::from).collect();
    own.sort_by_key(|n| n.to_lowercase());

    (own, deep.iter().filter_map(|d| d.split('/').next()).map(String::from).collect())
}

fn listing(ui: &mut Ui, cx: &mut Cx, s: &Session, package: &str) {
    ui.set_width(230.0);
    let (own, deep) = inside(s, package);
    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for d in deep {
            let path = format!("{package}/{d}");
            if item(ui, &format!("{d}/"), &count_text(s.p.scripts.list.iter().filter(|x| x.path.starts_with(&format!("{path}/"))).count())) {
                cx.acts.push(Act::Reveal(path));
            }
        }

        for n in own {
            if item(ui, &n, "") {
                cx.acts.push(Act::Go(View::Script(format!("{package}/{n}"))));
            }
        }
    });
}

fn one(ui: &mut Ui, cx: &mut Cx, s: &Session, c: &Crumb, last: bool, room: f32) {
    let th = cx.th;
    let w = c.width(ui, last).min(room);
    let live = !matches!(c.go, Go::Nowhere);
    let (rect, r) = ui.allocate_exact_size(vec2(w, 22.0), pick(live, Sense::click(), Sense::hover()));
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r));
    if live && (r.hovered() || open) {
        ui.painter().rect_filled(rect, 3.0, th.hover);
    }

    let mut x = rect.left() + 4.0;
    if let Some((g, ink)) = c.icon {
        icon(ui.painter(), pos2(x + 8.0, rect.center().y), g, ink);
        x += 22.0;
    }

    let fg = pick(last || (live && r.hovered()), th.text, th.dim);
    clipped(ui, Rect::from_min_max(pos2(x, rect.top()), pos2(rect.right() - 3.0, rect.bottom())), &c.text, c.font(last), fg);
    match &c.go {
        Go::View(v) if r.clicked() => cx.acts.push(Act::Go(v.clone())),
        Go::Package(p) => {
            egui::Popup::menu(&r).show(|ui| listing(ui, cx, s, p));
        }
        _ => {}
    }
}

fn show(ui: &mut Ui, cx: &mut Cx, s: &Session) {
    let th = cx.th;
    let (mut list, note) = trail(&th, s);
    let n = list.len();
    let room = ui.available_width() - pick(note.is_empty(), 0.0, 50.0);
    let widths: Vec<f32> = list.iter().enumerate().map(|(i, c)| c.width(ui, i + 1 == n) + STEP).collect();
    let cut = (0..n.max(1) - 1).find(|i| widths[*i..].iter().sum::<f32>() + pick(*i > 0, 34.0, 0.0) <= room).unwrap_or(n.max(1) - 1);
    ui.spacing_mut().item_spacing.x = 0.0;
    if cut > 0 {
        list.drain(1..cut);
        list[0].text = "\u{2026}".into();
    }

    let n = list.len();
    for (i, c) in list.iter().enumerate() {
        if i > 0 {
            let (gap, _) = ui.allocate_exact_size(vec2(STEP, 22.0), Sense::hover());
            icon(ui.painter(), gap.center(), glyph::CRUMB, th.faint);
        }

        let room = ui.available_width();
        one(ui, cx, s, c, i + 1 == n, room);
    }

    if !note.is_empty() {
        let (at, _) = ui.allocate_exact_size(vec2(48.0, 22.0), Sense::hover());
        ui.painter().text(pos2(at.left() + 4.0, at.center().y), Align2::LEFT_CENTER, note, FontId::proportional(SMALL), th.faint);
    }
}

pub fn bar(ui: &mut Ui, cx: &mut Cx, s: &mut Session, right: impl FnOnce(&mut Ui, &mut Cx, &mut Session)) {
    let th = cx.th;
    let frame = egui::Frame::NONE.fill(th.editor);
    egui::Panel::top("view-bar").exact_size(HEAD).frame(frame).show_separator_line(false).show(ui, |ui| {
        rule(ui, &th, ui.max_rect());
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(4.0);
            right(ui, cx, s);
            ui.add_space(8.0);
            ui.with_layout(Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(6.0);
                if tool(ui, &th, glyph::ARROW_LEFT, "Back (Alt+Left)", s.can_back(), false).clicked() {
                    cx.acts.push(Act::Back);
                }

                if tool(ui, &th, glyph::ARROW_RIGHT, "Forward (Alt+Right)", s.can_ahead(), false).clicked() {
                    cx.acts.push(Act::Ahead);
                }

                ui.add_space(8.0);
                show(ui, cx, s);
            });
        });
    });
}
