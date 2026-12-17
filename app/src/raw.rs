use std::sync::Arc;

use egui::{FontId, Rect, Sense, Ui, pos2, vec2};
use flense_core::document::RawTag;
use swf::TagCode;

use crate::app::{Act, Cx};
use crate::crumbs;
use crate::session::{Session, View};
use crate::theme::{MONO, ROW, SMALL, UI, pick};
use crate::widgets::{clipped, gap, item, list_row, search, size_text};

#[derive(Clone)]
struct Line {
    owner: Option<u16>,
    at: usize,
    depth: u8,
    frame: usize,
    tag: RawTag,
    text: String,
}

#[derive(Default)]
pub struct Raw {
    filter: String,
    built: Option<(u64, String)>,
    lines: Arc<Vec<Line>>,
    pub chosen: Option<(Option<u16>, usize)>,
    about: Option<(u64, Option<u16>, usize, String)>,
}

fn detail(s: &Session, t: &RawTag) -> String {
    let id = t.lead_id().filter(|_| t.defines());
    if let Some(id) = id {
        return s.name_of(id);
    }

    match t.parse(s.p.doc.version()) {
        Ok(swf::Tag::PlaceObject(p)) => {
            let what = match p.action {
                swf::PlaceObjectAction::Place(id) | swf::PlaceObjectAction::Replace(id) => s.name_of(id),
                _ => "move".into(),
            };
            let named = p.name.map(|n| format!(" as {}", s.p.doc.text(n))).unwrap_or_default();

            format!("depth {}: {what}{named}", p.depth)
        }
        Ok(swf::Tag::RemoveObject(r)) => format!("depth {}", r.depth),
        Ok(swf::Tag::FrameLabel(l)) => s.p.doc.text(l.label),
        Ok(swf::Tag::DoAbc2(a)) => s.p.doc.text(a.name),
        Ok(swf::Tag::ExportAssets(l)) => l.iter().take(12).map(|a| s.p.doc.text(a.name)).collect::<Vec<_>>().join(", "),
        Ok(swf::Tag::SymbolClass(l)) => l.iter().take(12).map(|a| s.p.doc.text(a.class_name)).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    }
}

fn squeeze(text: &str) -> String {
    let bare = |l: &str| l.trim().trim_end_matches(',').parse::<f64>().is_ok();
    let mut out = String::new();
    let mut run: Vec<&str> = Vec::new();
    for l in text.lines().chain([""]) {
        if bare(l) {
            run.push(l);
            continue;
        }

        if let Some(first) = run.first() {
            let pad = &first[..first.len() - first.trim_start().len()];
            let shown: Vec<&str> = run.iter().take(24).map(|r| r.trim()).collect();
            let rest = run.len().saturating_sub(24);
            let tail = pick(rest > 0, format!(" ... {rest} more"), String::new());
            out.push_str(&format!("{pad}{}{tail}\n", shown.join(" ")));
            run.clear();
        }

        out.push_str(l);
        out.push('\n');
    }

    out
}

fn rebuild(s: &mut Session) {
    let want = (s.stamp, s.raw.filter.trim().to_lowercase());
    if s.raw.built.as_ref() == Some(&want) {
        return;
    }

    let mut out = Vec::new();
    let mut frame = 1;
    for (i, t) in s.p.doc.tags.iter().enumerate() {
        out.push(Line { owner: None, at: i, depth: 0, frame, tag: t.clone(), text: detail(s, t) });
        frame += (t.kind() == Some(TagCode::ShowFrame)) as usize;
        let mut inner = 1;
        for (k, kid) in t.kids().into_iter().enumerate() {
            let next = (kid.kind() == Some(TagCode::ShowFrame)) as usize;
            out.push(Line { owner: t.lead_id(), at: k, depth: 1, frame: inner, text: detail(s, &kid), tag: kid });
            inner += next;
        }
    }

    if !want.1.is_empty() {
        out.retain(|l| l.tag.name().to_lowercase().contains(&want.1) || l.text.to_lowercase().contains(&want.1));
    }

    s.raw.lines = Arc::new(out);
    s.raw.built = Some(want);
}

pub fn show(ui: &mut Ui, cx: &mut Cx, s: &mut Session) {
    let th = cx.th;
    rebuild(s);
    let lines = s.raw.lines.clone();
    crumbs::bar(ui, cx, s, |ui, _, s| {
        ui.add_space(4.0);
        search(ui, &th, &mut s.raw.filter, "Filter by tag or name", 240.0);
    });
    if let Some((owner, at)) = s.raw.chosen {
        let found = lines.iter().find(|l| l.owner == owner && l.at == at).map(|l| l.tag.clone());
        if let Some(t) = found {
            egui::Panel::bottom("raw-view").resizable(true).default_size(280.0).min_size(120.0).frame(egui::Frame::NONE.fill(th.panel)).show(ui, |ui| view(ui, cx, s, &t, owner, at));
        }
    }

    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, th.editor);
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().id_salt("raw").auto_shrink([false, false]).show_rows(ui, ROW, lines.len(), |ui, range| {
        for i in range {
            line(ui, cx, s, &lines[i]);
        }
    });
}

fn line(ui: &mut Ui, cx: &mut Cx, s: &mut Session, l: &Line) {
    let th = cx.th;
    let (rect, r) = list_row(ui, &th, ROW, Sense::click(), s.raw.chosen == Some((l.owner, l.at)));

    let put = |x: f32, w: f32, text: &str, mono: bool, c: egui::Color32| {
        let font = pick(mono, FontId::monospace(SMALL), FontId::proportional(UI - 0.5));
        clipped(ui, Rect::from_min_size(pos2(rect.left() + x, rect.top()), vec2(w, ROW)), text, font, c);
    };
    let x = 12.0 + l.depth as f32 * 18.0;
    put(x, 54.0, &l.at.to_string(), true, th.faint);
    put(x + 56.0, 190.0, &l.tag.name(), false, th.text);
    put(280.0, 64.0, &format!("frame {}", l.frame), false, th.faint);
    put(356.0, 70.0, &size_text(l.tag.body().len()), false, th.dim);
    put(436.0, (rect.width() - 448.0).max(20.0), &l.text, false, th.dim);
    if r.clicked() || r.secondary_clicked() {
        s.raw.chosen = Some((l.owner, l.at));
    }

    let id = l.tag.lead_id().filter(|_| l.tag.defines());
    if let Some(id) = id.filter(|_| r.double_clicked()) {
        cx.acts.push(Act::Go(View::Char(id)));
    }

    r.context_menu(|ui| {
        ui.set_width(210.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        if let Some(id) = id {
            if item(ui, "Open", "") {
                cx.acts.push(Act::Go(View::Char(id)));
            }
        }

        if item(ui, "Save tag bytes...", "") {
            cx.acts.push(Act::SaveBytes(format!("{}_{}.bin", l.tag.name(), l.at), l.tag.body().to_vec()));
        }

        if item(ui, "Replace tag bytes...", "") {
            cx.acts.push(Act::ReplaceTag(l.owner, l.at, l.tag.code));
        }

        gap(ui);
        if item(ui, "Move up", "") {
            cx.acts.push(Act::MoveTag(l.owner, l.at, -1));
        }

        if item(ui, "Move down", "") {
            cx.acts.push(Act::MoveTag(l.owner, l.at, 1));
        }

        gap(ui);
        if item(ui, "Delete tag", "") {
            cx.acts.push(Act::DeleteTag(l.owner, l.at));
        }
    });
}

fn view(ui: &mut Ui, cx: &mut Cx, s: &mut Session, t: &RawTag, owner: Option<u16>, at: usize) {
    let th = cx.th;
    let fresh = matches!(&s.raw.about, Some((st, o, a, _)) if (*st, *o, *a) == (s.stamp, owner, at));
    if !fresh {
        let mut text = match t.parse(s.p.doc.version()) {
            Ok(p) => squeeze(&format!("{p:#?}")),
            Err(e) => e.to_string(),
        };
        let cut = text.char_indices().nth(40000).map(|(i, _)| i);
        if let Some(c) = cut {
            text.truncate(c);
            text.push_str("\n...");
        }

        s.raw.about = Some((s.stamp, owner, at, text));
    }

    ui.painter().hline(ui.max_rect().x_range(), ui.max_rect().top(), egui::Stroke::new(1.0, th.line));
    let wide = (ui.available_width() * 0.6).min(606.0);
    egui::Panel::left("raw-hex").exact_size(wide).resizable(false).frame(egui::Frame::NONE).show(ui, |ui| crate::media::hex(ui, &th, t.body()));
    let text = s.raw.about.as_ref().map(|a| a.3.as_str()).unwrap_or("");
    egui::ScrollArea::both().id_salt("about").auto_shrink([false, false]).show(ui, |ui| {
        let mut view = text;
        let frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 8));
        ui.add(egui::TextEdit::multiline(&mut view).font(FontId::monospace(MONO - 1.0)).frame(frame).desired_width(f32::INFINITY));
    });
}
