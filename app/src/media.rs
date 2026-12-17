use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, Color32, ColorImage, Context, FontId, Painter, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui, pos2, vec2};
use flense_core::document::Kind;
use flense_core::font::FontData;
use flense_core::specimen;

use crate::app::{Act, Cx};
use crate::crumbs;
use crate::glyph;
use crate::session::Session;
use crate::sound::{Wave, load};
use crate::theme::{MONO, Theme, pick};
use crate::widgets::{Look, button, count_text, field, label, size_text, slide, small, tool};

#[derive(Default)]
pub struct FontCache {
    stamp: u64,
    fonts: HashMap<u16, Option<Arc<FontData>>>,
    tex: HashMap<(u16, String, u32), Option<TextureHandle>>,
    pub sample: String,
    pub size: f32,
}

fn white(ctx: &Context, pix: flense_core::Pixmap) -> TextureHandle {
    let img = ColorImage::from_rgba_premultiplied([pix.width() as usize, pix.height() as usize], pix.data());

    ctx.load_texture("glyphs", img, TextureOptions::LINEAR)
}

impl FontCache {
    pub fn new() -> FontCache {
        FontCache { size: 40.0, ..Default::default() }
    }

    fn sync(&mut self, stamp: u64) {
        if self.stamp != stamp {
            self.stamp = stamp;
            self.fonts.clear();
            self.tex.clear();
        }
    }

    pub fn font(&mut self, s: &Session, id: u16) -> Option<Arc<FontData>> {
        self.sync(s.stamp);

        self.fonts.entry(id).or_insert_with(|| FontData::load(&s.p.doc, id).map(Arc::new)).clone()
    }

    pub fn sample(&mut self, ctx: &Context, s: &Session, id: u16) -> Option<TextureHandle> {
        self.line(ctx, s, id, "Aa", 64.0)
    }

    fn line(&mut self, ctx: &Context, s: &Session, id: u16, text: &str, size: f32) -> Option<TextureHandle> {
        let f = self.font(s, id)?;
        if self.tex.len() > 3000 {
            self.tex.clear();
        }

        self.tex.entry((id, text.to_string(), size as u32)).or_insert_with(|| specimen::line(&f, text, size as f64).map(|p| white(ctx, p))).clone()
    }

    fn one(&mut self, ctx: &Context, s: &Session, id: u16, idx: usize, size: f32) -> Option<TextureHandle> {
        let f = self.font(s, id)?;

        self.tex.entry((id, format!("#{idx}"), size as u32)).or_insert_with(|| specimen::glyphs(&f, &[idx], size as f64).map(|p| white(ctx, p))).clone()
    }
}

const UV: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

pub fn font(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: u16) {
    let th = cx.th;
    let f = match cx.fonts.font(s, id) {
        Some(f) => f,
        None => {
            label(ui, "This font could not be read", th.dim);
            return;
        }
    };
    crumbs::bar(ui, cx, s, |ui, cx, _| {
        ui.add_space(8.0);
        slide(ui, &th, &mut cx.fonts.size, 16.0..=120.0, 110.0, "Text size");
        ui.add_space(6.0);
        let w = (ui.available_width() * 0.42).min(280.0);
        field(ui, &th, &mut cx.fonts.sample, "Type to try this font", w);
        ui.add_space(6.0);
        small(ui, format!("{} glyphs", count_text(f.glyphs.len())), th.faint);
    });
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, th.stage);
    let text = pick(cx.fonts.sample.is_empty(), "The quick brown fox jumps over the lazy dog 0123456789".to_string(), cx.fonts.sample.clone());
    let ppp = ui.ctx().pixels_per_point();
    let size = cx.fonts.size;
    ui.add_space(18.0);
    if let Some(t) = cx.fonts.line(ui.ctx(), s, id, &text, size * ppp) {
        let (rect, _) = ui.allocate_exact_size(vec2(full.width(), t.resolution_vec2().y / ppp), Sense::hover());
        ui.painter().with_clip_rect(full).image(t.id(), Rect::from_min_size(pos2(full.left() + 12.0, rect.top()), t.resolution_vec2() / ppp), UV, th.text);
    }

    ui.add_space(10.0);
    let cell = 64.0;
    let cols = ((full.width() - 34.0) / (cell + 4.0)).floor().max(1.0) as usize;
    ui.spacing_mut().item_spacing.y = 4.0;
    egui::ScrollArea::vertical().id_salt("glyphs").auto_shrink([false, false]).show_rows(ui, cell + 14.0, f.glyphs.len().div_ceil(cols), |ui, range| {
        for r in range {
            let (row, _) = ui.allocate_exact_size(vec2(full.width() - 12.0, cell + 14.0), Sense::hover());
            for c in 0..cols {
                let i = r * cols + c;
                if i >= f.glyphs.len() {
                    continue;
                }

                let at = Rect::from_min_size(pos2(row.left() + 12.0 + c as f32 * (cell + 4.0), row.top()), vec2(cell, cell + 14.0));
                glyph_cell(ui, cx, s, &f, i, at);
            }
        }
    });
}

fn glyph_cell(ui: &mut Ui, cx: &mut Cx, s: &Session, f: &FontData, i: usize, at: Rect) {
    let th = cx.th;
    let r = ui.interact(at, ui.scope_id().with(("glyph", i)), Sense::hover());
    ui.painter().rect_filled(at, 3.0, pick(r.hovered(), th.hover, th.panel));
    if let Some(t) = cx.fonts.one(ui.ctx(), s, f.id, i, 34.0 * ui.ctx().pixels_per_point()) {
        let size = t.resolution_vec2() / ui.ctx().pixels_per_point();
        let k = ((at.width() - 6.0) / size.x).min(1.0);
        ui.painter().image(t.id(), Rect::from_center_size(at.center() - vec2(0.0, 6.0), size * k), UV, th.text);
    }

    let code = f.codes.get(i).copied();
    let text = code.map(|c| format!("{c:04X}")).unwrap_or_else(|| format!("#{i}"));
    ui.painter().text(pos2(at.center().x, at.bottom() - 8.0), Align2::CENTER_CENTER, text, FontId::monospace(10.0), th.faint);
}

pub fn wave(s: &mut Session, id: u16) -> Option<&Wave> {
    if !s.waves.contains_key(&id) {
        let w = load(&s.p.doc, Some(id), false).ok()?;
        s.waves.insert(id, w);
    }

    s.waves.get(&id)
}

pub fn draw_wave(p: &Painter, rect: Rect, peaks: &[(f32, f32)], color: Color32, at: Option<f32>, lit: Color32) {
    let n = (rect.width() as usize).max(1);
    for x in 0..n {
        let from = x * peaks.len() / n;
        let to = ((x + 1) * peaks.len() / n).max(from + 1).min(peaks.len());
        let (low, high) = peaks[from.min(to)..to].iter().fold((0f32, 0f32), |a, b| (a.0.min(b.0), a.1.max(b.1)));
        let px = rect.left() + x as f32 + 0.5;
        let mid = rect.center().y;
        let half = rect.height() / 2.0;
        let c = pick(at.is_some_and(|a| x as f32 / n as f32 <= a), lit, color);
        p.vline(px, (mid - high * half - 0.5)..=(mid - low * half + 0.5), Stroke::new(1.0, c));
    }
}

fn clock(t: f64) -> String {
    format!("{}:{:05.2}", (t / 60.0) as u32, t % 60.0)
}

pub fn sound(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: u16) {
    let th = cx.th;
    let key = (s.id, Some(id));
    let (pcm, about) = match wave(s, id) {
        Some(w) => (w.pcm.clone(), w.about.clone()),
        None => {
            let why = load(&s.p.doc, Some(id), false).err().map(|e| e.to_string()).unwrap_or_default();
            centered(ui, &th, &why);
            return;
        }
    };
    let now = cx.player.position(key);
    let total = pcm.seconds();
    crumbs::bar(ui, cx, s, |ui, cx, _| {
        let (ic, tip) = pick(now.is_some(), (glyph::SQUARE, "Stop (Space)"), (glyph::PLAY, "Play (Space)"));
        let space = ui.ctx().memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(egui::Key::Space));
        if tool(ui, &th, ic, tip, true, now.is_some()).clicked() || space {
            cx.acts.push(match now {
                Some(_) => Act::StopSound,
                None => Act::Play(id, 0.0),
            });
        }

        ui.add_space(4.0);
        label(ui, format!("{} / {}", clock(now.unwrap_or(0.0)), clock(total)), th.dim);
        ui.add_space(8.0);
        small(ui, about, th.faint);
    });
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, th.stage);
    let area = Rect::from_center_size(full.center(), vec2(full.width() - 48.0, (full.height() - 60.0).min(260.0)));
    let r = ui.interact(area, ui.scope_id().with("wave"), Sense::click());
    if let Some(w) = s.waves.get(&id) {
        draw_wave(ui.painter(), area, &w.peaks, th.dim, now.map(|n| (n / total.max(0.001)) as f32), th.accent);
    }

    if let Some(p) = r.interact_pointer_pos().filter(|_| r.clicked()) {
        cx.acts.push(Act::Play(id, ((p.x - area.left()) / area.width()).clamp(0.0, 1.0) as f64 * total));
    }

    if now.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

pub fn centered(ui: &mut Ui, th: &Theme, text: &str) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0.0, th.stage);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(13.0), th.dim);
    ui.allocate_rect(rect, Sense::hover());
}

pub fn binary(ui: &mut Ui, cx: &mut Cx, s: &mut Session, id: u16) {
    let th = cx.th;
    let raw = match s.p.doc.char_tag(id) {
        Some(t) => t.clone(),
        None => return,
    };
    let skip = match s.p.doc.chars.get(&id).map(|c| c.kind) {
        Some(Kind::Binary) => 6,
        _ => 0,
    };
    let data = raw.body().get(skip..).unwrap_or(&[]);
    let ext = flense_core::export::batch::binary_ext(data);
    crumbs::bar(ui, cx, s, |ui, cx, _| {
        ui.add_space(4.0);
        if ext == "swf" && button(ui, &th, glyph::EXTERNAL_LINK, "Open this SWF", Look::Main, true).clicked() {
            cx.acts.push(Act::OpenInner(id));
        }

        ui.add_space(4.0);
        small(ui, size_text(data.len()), th.faint);
    });
    hex(ui, &th, data);
}

pub fn hex(ui: &mut Ui, th: &Theme, data: &[u8]) {
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, th.editor);
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(6.0);
    let font = FontId::monospace(MONO - 1.0);
    egui::ScrollArea::both().id_salt("hex").auto_shrink([false, false]).show_rows(ui, 18.0, data.len().div_ceil(16), |ui, range| {
        for r in range {
            let part = &data[r * 16..((r + 1) * 16).min(data.len())];
            let (rect, _) = ui.allocate_exact_size(vec2(620.0, 18.0), Sense::hover());
            let y = rect.center().y;
            let p = ui.painter();
            p.text(pos2(rect.left() + 14.0, y), Align2::LEFT_CENTER, format!("{:08x}", r * 16), font.clone(), th.faint);
            let text: Vec<String> = part.iter().map(|b| format!("{b:02x}")).collect();
            p.text(pos2(rect.left() + 92.0, y), Align2::LEFT_CENTER, text.join(" "), font.clone(), th.text);
            let chars: String = part.iter().map(|b| pick(b.is_ascii_graphic() || *b == b' ', *b as char, '.')).collect();
            p.text(pos2(rect.left() + 462.0, y), Align2::LEFT_CENTER, chars, font.clone(), th.code.string);
        }
    });
}
