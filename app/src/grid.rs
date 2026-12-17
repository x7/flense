use std::collections::BTreeSet;
use std::sync::Arc;

use egui::{Align2, Color32, FontId, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use flense_core::document::Kind;

use crate::app::{Act, Cx};
use crate::crumbs;
use crate::glyph;
use crate::menus;
use crate::session::{Session, View, icon_of, ink_of};
use crate::theme::{SMALL, UI, pick, strong};
use crate::tree::{drawable, holder};
use crate::widgets::{Look, button, checker, clipped, combo, search, size_text, slide, small, width_of};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Order {
    #[default]
    Id,
    Name,
    Bytes,
    Used,
}

#[derive(Default)]
pub struct Grid {
    pub order: Order,
    pub filter: String,
    built: Option<(u64, Kind, Order, String)>,
    list: Arc<Vec<u16>>,
    anchor: Option<u16>,
}

fn order_name(o: Order) -> String {
    match o {
        Order::Id => "Sort by id",
        Order::Name => "Sort by name",
        Order::Bytes => "Largest first",
        Order::Used => "Most used first",
    }.into()
}

fn rebuild(s: &mut Session, kind: Kind) {
    let want = (s.stamp, kind, s.grid.order, s.grid.filter.to_lowercase());
    if s.grid.built.as_ref() == Some(&want) {
        return;
    }

    let mut list: Vec<u16> = s.p.doc.chars.values().filter(|c| c.kind == kind && !holder(c)).map(|c| c.id).filter(|id| want.3.is_empty() || s.name_of(*id).to_lowercase().contains(&want.3) || id.to_string() == want.3).collect();
    match s.grid.order {
        Order::Id => {}
        Order::Name => list.sort_by_cached_key(|id| s.name_of(*id).to_lowercase()),
        Order::Bytes => list.sort_by_key(|id| std::cmp::Reverse(s.sizes.get(id).copied().unwrap_or(0))),
        Order::Used => list.sort_by_key(|id| std::cmp::Reverse(s.p.uses.needed_by(*id).len())),
    }

    s.grid.list = Arc::new(list);
    s.grid.built = Some(want);
}

fn tools(ui: &mut Ui, cx: &mut Cx, s: &mut Session, kind: Kind, bare: bool) {
    let th = cx.th;
    let n = s.picked.len();
    let text = match n {
        0 => "Export all".to_string(),
        n => format!("Export {n}"),
    };
    ui.add_space(4.0);
    if button(ui, &th, glyph::DOWNLOAD, &text, Look::Plain, !bare).clicked() {
        cx.acts.push(match n {
            0 => Act::ExportKind(kind),
            _ => Act::Export(s.targets()),
        });
    }

    ui.add_space(4.0);
    combo(ui, "order", &mut s.grid.order, &[Order::Id, Order::Name, Order::Bytes, Order::Used], order_name, 136.0);
    search(ui, &th, &mut s.grid.filter, "Filter", 180.0);
    ui.add_space(6.0);
    let r = slide(ui, &th, &mut cx.settings.cell, 72.0..=260.0, 100.0, "Picture size");
    if r.drag_stopped() || r.clicked() {
        cx.settings.save();
    }
}

pub fn show(ui: &mut Ui, cx: &mut Cx, s: &mut Session, kind: Kind) {
    let th = cx.th;
    rebuild(s, kind);
    let list = s.grid.list.clone();
    crumbs::bar(ui, cx, s, |ui, cx, s| tools(ui, cx, s, kind, list.is_empty()));
    let cell = cx.settings.cell;
    let (gap, foot) = (10.0, 22.0);
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, th.stage);
    let wide = full.width() - 24.0 - 10.0;
    let cols = ((wide + gap) / (cell + gap)).floor().max(1.0) as usize;
    let cw = (wide - gap * (cols as f32 - 1.0)) / cols as f32;
    let high = cell + foot;
    keys(ui, cx, s, &list);
    ui.add_space(12.0);
    ui.spacing_mut().item_spacing.y = gap;
    let area = egui::ScrollArea::vertical().id_salt(("grid", format!("{kind:?}"))).auto_shrink([false, false]);
    area.show_rows(ui, high, list.len().div_ceil(cols), |ui, range| {
        for r in range {
            let (row, _) = ui.allocate_exact_size(vec2(full.width() - 12.0, high), Sense::hover());
            for c in 0..cols {
                if let Some(id) = list.get(r * cols + c) {
                    let at = Rect::from_min_size(pos2(row.left() + 12.0 + c as f32 * (cw + gap), row.top()), vec2(cw, high));
                    one(ui, cx, s, *id, at, &list);
                }
            }
        }
    });
}

fn keys(ui: &mut Ui, cx: &mut Cx, s: &mut Session, list: &[u16]) {
    if ui.ctx().memory(|m| m.focused().is_some()) {
        return;
    }

    if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, egui::Key::A)) {
        s.picked = list.iter().copied().collect();
    }

    if ui.input(|i| i.key_pressed(egui::Key::Enter)) && s.picked.len() == 1 {
        cx.acts.extend(s.picked.first().map(|id| Act::Go(View::Char(*id))));
    }
}

fn click(ui: &Ui, s: &mut Session, id: u16, list: &[u16]) {
    let m = ui.input(|i| i.modifiers);
    if m.shift
        && let Some(a) = s.grid.anchor.and_then(|a| list.iter().position(|i| *i == a))
        && let Some(b) = list.iter().position(|i| *i == id)
    {
        s.picked = list[a.min(b)..=a.max(b)].iter().copied().collect();
        return;
    }

    s.grid.anchor = Some(id);
    if m.command {
        if !s.picked.remove(&id) {
            s.picked.insert(id);
        }

        return;
    }

    s.picked = BTreeSet::from([id]);
}

fn one(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: u16, rect: Rect, list: &[u16]) {
    let th = cx.th;
    let r = ui.interact(rect, ui.scope_id().with(("cell", id)), Sense::click());
    let on = s.picked.contains(&id);
    let kind = s.p.doc.chars.get(&id).map(|c| c.kind).unwrap_or(Kind::Binary);
    let pic = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - 22.0));
    match drawable(kind) {
        true => {
            checker(ui.painter(), pic, &th);
            picture(ui, cx, s, id, pic.shrink(6.0));
        }
        false => {
            ui.painter().rect_filled(pic, 0.0, th.editor);
            face_of(ui, cx, s, id, kind, pic);
        }
    }

    let edge = pick(on, Stroke::new(2.0, th.accent), Stroke::new(1.0, pick(r.hovered(), th.faint, Color32::TRANSPARENT)));
    ui.painter().rect_stroke(pic, 2.0, edge, StrokeKind::Outside);
    let name = s.name_of(id);
    let font = FontId::proportional(UI - 0.5);
    let w = width_of(ui, &name, font.clone()).min(rect.width() - 8.0);
    let tag = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 9.0), vec2(w + 8.0, 18.0));
    if on {
        ui.painter().rect_filled(tag, 3.0, th.selected);
    }

    clipped(ui, tag.shrink2(vec2(4.0, 0.0)), &name, font, th.text);
    let r = r.on_hover_ui(|ui| {
        ui.label(&name);
        small(ui, format!("Id {id}, {}", size_text(s.sizes.get(&id).copied().unwrap_or(0))), th.dim);
    });
    if r.double_clicked() {
        cx.acts.push(Act::Go(View::Char(id)));
        return;
    }

    if r.clicked() {
        click(ui, s, id, list);
    }

    if r.secondary_clicked() && !on {
        s.picked = BTreeSet::from([id]);
    }

    r.context_menu(|ui| {
        let ids = s.targets();
        menus::character(ui, cx, s, &ids);
    });
}

pub fn picture(ui: &mut Ui, cx: &mut Cx, s: &Session, id: u16, rect: Rect) {
    if let Some(t) = cx.thumbs.get(s.id, &s.p.stage, s.stamp, Some(id)) {
        let size = t.resolution_vec2();
        let k = (rect.width() / size.x).min(rect.height() / size.y).min(1.0);
        ui.painter().image(t.id(), Rect::from_center_size(rect.center(), size * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
        return;
    }

    let kind = s.p.doc.chars.get(&id).map(|c| c.kind).unwrap_or(Kind::Sprite);
    glyph::paint(ui.painter(), rect.center(), icon_of(kind), pick(rect.height() > 60.0, 32.0, glyph::SIZE), ink_of(&cx.th, kind));
}

fn face_of(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: u16, kind: Kind, rect: Rect) {
    let th = cx.th;
    if kind == Kind::Font {
        let tex = cx.fonts.sample(ui.ctx(), s, id);
        if let Some(t) = tex {
            let size = t.resolution_vec2();
            let k = ((rect.width() - 16.0) / size.x).min((rect.height() - 16.0) / size.y).min(1.0);
            ui.painter().image(t.id(), Rect::from_center_size(rect.center(), size * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), th.text);
            return;
        }
    }

    if kind == Kind::Sound {
        if let Some(w) = crate::media::wave(s, id) {
            crate::media::draw_wave(ui.painter(), rect.shrink2(vec2(8.0, 14.0)), &w.peaks, th.dim, None, th.accent);
            return;
        }
    }

    glyph::paint(ui.painter(), rect.center(), icon_of(kind), 32.0, ink_of(&th, kind));
    if kind == Kind::Binary {
        let head = s.p.doc.char_tag(id).map(|t| flense_core::export::batch::binary_ext(t.body().get(6..).unwrap_or(&[])).to_uppercase()).unwrap_or_default();
        ui.painter().text(rect.center() + vec2(0.0, 26.0), Align2::CENTER_CENTER, head, strong(SMALL), th.dim);
    }
}
