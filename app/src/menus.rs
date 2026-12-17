use egui::Ui;
use flense_core::document::Kind;
use flense_core::edit::replaceable;
use flense_core::place::Spot;

use crate::app::{Act, Cx};
use crate::session::{Session, View};
use crate::tree::drawable;
use crate::widgets::{gap, item, item_on, small};

pub fn character(ui: &mut Ui, cx: &mut Cx, s: &Session, ids: &[u16]) {
    ui.set_width(230.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    let first = match ids.first().and_then(|i| s.p.doc.chars.get(i)) {
        Some(c) => c.clone(),
        None => return,
    };
    let one = ids.len() == 1;
    let head = match one {
        true => s.name_of(first.id),
        false => format!("{} items", ids.len()),
    };
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        small(ui, head, cx.th.faint);
    });
    if one && item(ui, "Open", "Enter") {
        cx.acts.push(Act::Go(View::Char(first.id)));
    }

    if item(ui, "Export...", "") {
        cx.acts.push(Act::Export(ids.to_vec()));
    }

    let fits = drawable(first.kind) && first.kind != Kind::Image;
    if one && fits && item(ui, "Place on the main timeline", "") {
        cx.acts.push(Act::PlaceOnStage(first.id));
    }

    if one && item(ui, "Duplicate", "") {
        cx.acts.push(Act::Duplicate(first.id));
    }

    gap(ui);
    let can = !replaceable(first.kind).is_empty();
    if one && item_on(ui, "Replace with file...", "", can) {
        cx.acts.push(Act::Replace(first.id));
    }

    let label = match s.p.doc.as3 {
        true => "Class...",
        false => "Export name...",
    };
    if one && item(ui, label, "") {
        cx.acts.push(Act::AskRename(first.id));
    }

    if one && first.kind == Kind::Binary && item(ui, "Open as SWF", "") {
        cx.acts.push(Act::OpenInner(first.id));
    }

    if one && item(ui, "Copy id", "") {
        ui.ctx().copy_text(first.id.to_string());
    }

    gap(ui);
    if item(ui, "Remove...", "Del") {
        cx.acts.push(Act::AskRemove(ids.to_vec()));
    }
}

pub fn placed(ui: &mut Ui, cx: &mut Cx, s: &Session, spot: &Spot) {
    ui.set_width(230.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    let near = |up: bool| {
        let mut all: Vec<u16> = s.p.stage.shown(spot.owner, spot.frame).iter().map(|x| x.placed.depth).filter(|d| (*d > spot.depth) == up && *d != spot.depth).collect();
        all.sort_unstable();

        match up {
            true => all.first().copied(),
            false => all.last().copied(),
        }
    };
    for (text, up) in [("Bring forward", true), ("Send backward", false)] {
        let other = near(up);
        if item_on(ui, text, "", other.is_some()) {
            cx.acts.extend(other.map(|d| Act::SwapPlaced(*spot, d)));
        }
    }

    if item(ui, "Take off the stage", "Del") {
        cx.acts.push(Act::RemovePlaced(*spot));
    }

    gap(ui);
}

pub fn script(ui: &mut Ui, cx: &mut Cx, path: &str, class: bool) {
    ui.set_width(210.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    if item(ui, "Open", "") {
        cx.acts.push(Act::Go(View::Script(path.to_string())));
    }

    if item(ui, "Export...", "") {
        cx.acts.push(Act::ExportScripts(vec![path.to_string()]));
    }

    if class && item(ui, "Rename...", "") {
        cx.acts.push(Act::AskMove(path.to_string()));
    }

    if item(ui, "Copy path", "") {
        ui.ctx().copy_text(path.replace('/', "."));
    }
}
