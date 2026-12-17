use egui::{Align2, Color32, FontId, Id, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::glyph::{self, Glyph};
use crate::theme::{CTRL, CURVE, HEAD, PAD, QUICK, ROW, SMALL, Theme, UI, blend, pick, strong};

pub fn width_of(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x)
}

pub fn icon(p: &Painter, at: Pos2, which: Glyph, color: Color32) {
    glyph::paint(p, at, which, glyph::SIZE, color);
}

pub fn clipped(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap.max_width = rect.width().max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let w = g.size().x;
    ui.painter().galley(pos2(rect.left(), rect.center().y - g.size().y / 2.0), g, color);

    w
}

pub fn warmth(ui: &Ui, id: Id, on: bool) -> f32 {
    ui.ctx().animate_bool_with_time(id, on, QUICK)
}

fn shade(ui: &Ui, th: &Theme, r: &Response, base: Color32) -> Color32 {
    if r.is_pointer_button_down_on() {
        return th.pressed;
    }

    blend(base, th.hover, warmth(ui, r.id.with("warm"), r.hovered()))
}

pub fn row_fill(th: &Theme, r: &Response, on: bool) -> Option<Color32> {
    match (on, r.is_pointer_button_down_on(), r.hovered() || r.context_menu_opened()) {
        (true, ..) => Some(th.selected),
        (_, true, _) => Some(th.pressed),
        (_, _, true) => Some(th.hover),
        _ => None,
    }
}

pub fn list_row(ui: &mut Ui, th: &Theme, high: f32, sense: Sense, on: bool) -> (Rect, Response) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), high), sense);
    if let Some(f) = row_fill(th, &r, on) {
        ui.painter().rect_filled(rect, 0.0, f);
    }

    (rect, r)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Plain,
    Main,
    Danger,
}

pub fn button(ui: &mut Ui, th: &Theme, ic: impl Into<Option<Glyph>>, text: &str, look: Look, on: bool) -> Response {
    let ic = ic.into();
    let iw = pick(ic.is_some(), 22.0, 0.0);
    let w = width_of(ui, text, FontId::proportional(UI)) + iw + 24.0;
    let (rect, r) = ui.allocate_exact_size(vec2(w, CTRL), pick(on, Sense::click(), Sense::hover()));
    let solid = |c: Color32| {
        let lift = blend(c, Color32::WHITE, 0.10 * warmth(ui, r.id.with("warm"), r.hovered()));

        pick(r.is_pointer_button_down_on(), blend(c, Color32::BLACK, 0.18), lift)
    };
    let none = Color32::TRANSPARENT;
    let (fill, fg, line) = match (look, on) {
        (_, false) => (none, th.faint.gamma_multiply(0.75), th.line),
        (Look::Main, _) => (solid(th.accent), th.on_accent, none),
        (Look::Danger, _) => (solid(pick(th.dark, Color32::from_rgb(0xb0, 0x45, 0x38), th.red)), th.on_accent, none),
        (Look::Plain, _) => (shade(ui, th, &r, th.button), th.text, th.edge),
    };
    ui.painter().rect(rect, CURVE, fill, Stroke::new(1.0, line), StrokeKind::Inside);
    focus(ui, th, &r, rect);
    if let Some(g) = ic {
        icon(ui.painter(), pos2(rect.left() + 18.0, rect.center().y), g, pick(look == Look::Plain && on, th.dim, fg));
    }

    ui.painter().text(pos2(rect.left() + 12.0 + iw, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(UI), fg);

    r
}

fn focus(ui: &Ui, th: &Theme, r: &Response, rect: Rect) {
    if r.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.0), CURVE + 1.0, Stroke::new(1.0, th.accent), StrokeKind::Outside);
    }
}

pub fn tool(ui: &mut Ui, th: &Theme, ic: Glyph, tip: &str, on: bool, lit: bool) -> Response {
    tool_in(ui, th, ic, tip, on, lit, th.dim)
}

pub fn tool_in(ui: &mut Ui, th: &Theme, ic: Glyph, tip: &str, on: bool, lit: bool, ink: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(CTRL), pick(on, Sense::click(), Sense::hover()));
    if !on {
        icon(ui.painter(), rect.center(), ic, th.faint.gamma_multiply(0.5));

        return r.on_hover_text(tip);
    }

    let warm = warmth(ui, r.id.with("warm"), r.hovered() || lit);
    let fill = pick(r.is_pointer_button_down_on(), th.pressed, th.hover.gamma_multiply(warm));
    ui.painter().rect_filled(rect, CURVE, fill);
    focus(ui, th, &r, rect);
    icon(ui.painter(), rect.center(), ic, blend(ink, pick(ink == th.dim, th.text, ink), warm));

    r.on_hover_text(tip)
}

pub fn toggle_row<T: PartialEq + Copy>(ui: &mut Ui, th: &Theme, value: &mut T, options: &[(T, &str)]) -> bool {
    let font = FontId::proportional(UI - 0.5);
    let widths: Vec<f32> = options.iter().map(|(_, t)| width_of(ui, t, font.clone()).round() + 20.0).collect();
    let (rect, whole) = ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 4.0, CTRL), Sense::hover());
    let now = options.iter().position(|o| o.0 == *value).unwrap_or(0);
    let from = rect.left() + 2.0 + widths[..now].iter().sum::<f32>();
    let x = ui.ctx().animate_value_with_time(whole.id.with("x"), from - rect.left(), QUICK) + rect.left();
    let w = ui.ctx().animate_value_with_time(whole.id.with("w"), widths[now], QUICK);
    ui.painter().rect(rect, CURVE, pick(th.dark, th.stage, th.bar), Stroke::new(1.0, th.line), StrokeKind::Inside);
    ui.painter().rect(Rect::from_min_size(pos2(x, rect.top() + 2.0), vec2(w, CTRL - 4.0)), CURVE - 1.0, pick(th.dark, th.pressed, th.field), Stroke::new(1.0, pick(th.dark, Color32::TRANSPARENT, th.edge)), StrokeKind::Inside);
    let mut left = rect.left() + 2.0;
    let mut changed = false;
    for ((v, text), w) in options.iter().zip(widths) {
        let cell = Rect::from_min_size(pos2(left, rect.top()), vec2(w, CTRL));
        let r = ui.interact(cell, whole.id.with(*text), Sense::click());
        let on = *v == *value;
        ui.painter().text(cell.center(), Align2::CENTER_CENTER, text, font.clone(), pick(on || r.hovered(), th.text, th.faint));
        if r.clicked() && !on {
            *value = *v;
            changed = true;
        }

        left += w;
    }

    changed
}

pub fn check(ui: &mut Ui, th: &Theme, on: &mut bool, text: &str, enabled: bool) -> Response {
    let w = width_of(ui, text, FontId::proportional(UI)) + 26.0;
    let (rect, mut r) = ui.allocate_exact_size(vec2(w, CTRL), pick(enabled, Sense::click(), Sense::hover()));
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }

    let b = Rect::from_center_size(pos2(rect.left() + 8.0, rect.center().y), Vec2::splat(14.0));
    let k = warmth(ui, r.id.with("on"), *on && enabled);
    let warm = warmth(ui, r.id.with("warm"), r.hovered());
    let line = blend(blend(th.edge, th.faint, warm), th.accent, k);
    ui.painter().rect(b, 3.0, blend(th.field, th.accent, k), Stroke::new(1.0, line), StrokeKind::Inside);
    if *on {
        icon(ui.painter(), b.center(), glyph::CHECK, pick(enabled, th.on_accent, th.faint));
    }

    ui.painter().text(pos2(rect.left() + 24.0, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(UI), pick(enabled, th.text, th.faint));

    r
}

fn entry(ui: &mut Ui, th: &Theme, text: &mut String, hint: &str, width: f32, sides: (i8, i8)) -> Response {
    let margin = egui::Margin { left: sides.0, right: sides.1, top: 2, bottom: 2 };
    let back = ui.painter().add(egui::Shape::Noop);
    let edit = egui::TextEdit::singleline(text).hint_text(egui::RichText::new(hint).color(th.faint)).desired_width(width).frame(egui::Frame::NONE.inner_margin(margin)).align(Align2::LEFT_CENTER);
    let r = ui.add_sized(vec2(width, CTRL), edit);
    let focused = warmth(ui, r.id.with("focus"), r.has_focus());
    let line = blend(pick(r.hovered(), th.edge, th.line), th.accent, focused);
    ui.painter().set(back, egui::epaint::RectShape::new(r.rect, CURVE, th.field, Stroke::new(1.0, line), StrokeKind::Inside));

    r
}

pub fn field(ui: &mut Ui, th: &Theme, text: &mut String, hint: &str, width: f32) -> Response {
    entry(ui, th, text, hint, width, (8, 8))
}

pub fn search(ui: &mut Ui, th: &Theme, text: &mut String, hint: &str, width: f32) -> Response {
    let mut r = entry(ui, th, text, hint, width, (27, 24));
    icon(ui.painter(), pos2(r.rect.left() + 15.0, r.rect.center().y), glyph::SEARCH, pick(r.has_focus(), th.dim, th.faint));
    if text.is_empty() {
        return r;
    }

    let at = Rect::from_center_size(pos2(r.rect.right() - 13.0, r.rect.center().y), Vec2::splat(18.0));
    let x = ui.interact(at, r.id.with("clear"), Sense::click());
    icon(ui.painter(), at.center(), glyph::X, pick(x.hovered(), th.text, th.faint));
    if x.clicked() {
        text.clear();
        r.mark_changed();
    }

    r
}

pub fn slide(ui: &mut Ui, th: &Theme, value: &mut f32, range: std::ops::RangeInclusive<f32>, width: f32, tip: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(width, CTRL), Sense::click_and_drag());
    let (low, high) = (*range.start(), *range.end());
    let rail = Rect::from_center_size(rect.center(), vec2(width - 12.0, 3.0));
    if let Some(p) = r.interact_pointer_pos() {
        *value = low + (high - low) * ((p.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
    }

    let x = rail.left() + rail.width() * (*value - low) / (high - low);
    let warm = warmth(ui, r.id.with("warm"), r.hovered() || r.dragged());
    ui.painter().rect_filled(rail, 1.5, th.pressed);
    ui.painter().rect_filled(rail.with_max_x(x), 1.5, blend(th.faint, th.dim, warm));
    ui.painter().circle_filled(pos2(x, rail.center().y), 5.0, blend(th.dim, th.text, warm));

    r.on_hover_text(tip)
}

pub fn label(ui: &mut Ui, text: impl Into<String>, color: Color32) -> Response {
    ui.label(egui::RichText::new(text).color(color))
}

pub fn small(ui: &mut Ui, text: impl Into<String>, color: Color32) -> Response {
    ui.label(egui::RichText::new(text).size(SMALL).color(color))
}

pub fn title(ui: &mut Ui, th: &Theme, text: impl Into<String>) -> Response {
    ui.add(egui::Label::new(egui::RichText::new(text).font(strong(UI)).color(th.text)).truncate())
}

pub fn rule(ui: &Ui, th: &Theme, rect: Rect) {
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, th.line));
}

pub fn head(ui: &mut Ui, th: &Theme, text: &str) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEAD), Sense::hover());
    rule(ui, th, rect);
    ui.painter().text(pos2(rect.left() + PAD, rect.center().y), Align2::LEFT_CENTER, text, strong(UI), th.text);

    rect
}

pub fn section(ui: &mut Ui, th: &Theme, text: &str, count: Option<usize>, open: &mut bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW + 5.0), Sense::click());
    ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, th.line));
    if r.clicked() {
        *open = !*open;
    }

    let fg = blend(th.faint, th.text, warmth(ui, r.id.with("warm"), r.hovered()));
    icon(ui.painter(), pos2(rect.left() + 12.0, rect.center().y), pick(*open, glyph::CHEVRON_DOWN, glyph::CHEVRON_RIGHT), fg);
    ui.painter().text(pos2(rect.left() + 24.0, rect.center().y), Align2::LEFT_CENTER, text, strong(UI - 0.5), th.text);
    if let Some(n) = count {
        ui.painter().text(pos2(rect.right() - PAD, rect.center().y), Align2::RIGHT_CENTER, count_text(n), FontId::proportional(SMALL), th.faint);
    }

    *open
}

fn menu_row(ui: &mut Ui, lit: bool) -> (Rect, Response) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), CTRL), Sense::click());
    if ui.is_enabled() && (r.hovered() || lit) {
        ui.painter().rect_filled(rect, CURVE - 1.0, ui.visuals().widgets.open.weak_bg_fill);
    }

    (rect.shrink2(vec2(10.0, 0.0)), r)
}

pub fn branch(ui: &mut Ui, text: &str, inside: impl FnOnce(&mut Ui)) {
    let id = ui.next_auto_id();
    let open = egui::containers::menu::SubMenu::id_from_widget_id(id);
    let lit = egui::containers::menu::MenuState::from_ui(ui, |s, _| s.open_item == Some(open));
    let (room, r) = menu_row(ui, lit);
    clipped(ui, room, text, FontId::proportional(UI), ui.visuals().text_color());
    icon(ui.painter(), pos2(room.right() - 4.0, room.center().y), glyph::CHEVRON_RIGHT, ui.visuals().widgets.noninteractive.fg_stroke.color);
    egui::containers::menu::SubMenu::new().show(ui, &r, inside);
}

pub fn item(ui: &mut Ui, text: &str, keys: &str) -> bool {
    let (room, r) = menu_row(ui, false);
    let (fg, weak) = (ui.visuals().text_color(), ui.visuals().widgets.noninteractive.fg_stroke.color);
    let keys = keys.replace("Ctrl+", pick(cfg!(target_os = "macos"), "Cmd+", "Ctrl+"));
    let used = width_of(ui, &keys, FontId::proportional(SMALL));
    clipped(ui, room.with_max_x(room.right() - used - 8.0), text, FontId::proportional(UI), fg);
    ui.painter().text(room.right_center(), Align2::RIGHT_CENTER, keys, FontId::proportional(SMALL), weak);
    let hit = r.clicked();
    if hit {
        ui.close();
    }

    hit
}

pub fn item_on(ui: &mut Ui, text: &str, keys: &str, on: bool) -> bool {
    ui.add_enabled_ui(on, |ui| item(ui, text, keys)).inner
}

pub fn gap(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), Sense::hover());
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().hline(rect.shrink2(vec2(6.0, 0.0)).x_range(), rect.center().y, line);
}

pub fn combo<T: PartialEq + Copy>(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, value: &mut T, options: &[T], name: impl Fn(T) -> String, width: f32) -> bool {
    let mut changed = false;
    let arrow = |ui: &Ui, rect: Rect, _: &egui::style::WidgetVisuals, _: bool| icon(ui.painter(), rect.center(), glyph::CHEVRON_DOWN, ui.visuals().widgets.noninteractive.fg_stroke.color);
    let pop = |style: &mut egui::Style| style.spacing.item_spacing.y = 0.0;
    egui::ComboBox::from_id_salt(id).selected_text(name(*value)).width(width).truncate().icon(arrow).popup_style(egui::style::StyleModifier::new(pop)).show_ui(ui, |ui| {
        ui.set_min_width(width - 8.0);
        for o in options {
            if choice(ui, &name(*o), *value == *o) {
                *value = *o;
                changed = true;
            }
        }
    });

    changed
}

fn choice(ui: &mut Ui, text: &str, on: bool) -> bool {
    let wide = width_of(ui, text, FontId::proportional(UI)) + 42.0;
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width().max(wide), CTRL), Sense::click());
    let v = ui.visuals();
    if r.hovered() {
        ui.painter().rect_filled(rect, CURVE - 1.0, v.widgets.open.weak_bg_fill);
    }

    if on {
        icon(ui.painter(), pos2(rect.left() + 13.0, rect.center().y), glyph::CHECK, v.text_color());
    }

    ui.painter().text(pos2(rect.left() + 26.0, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(UI), v.text_color());
    if r.clicked() {
        ui.close();
    }

    r.clicked()
}

pub fn count_text(n: usize) -> String {
    let raw = n.to_string();
    let mut out = String::new();
    for (i, c) in raw.chars().enumerate() {
        if i > 0 && (raw.len() - i) % 3 == 0 {
            out.push(',');
        }

        out.push(c);
    }

    out
}

pub fn size_text(n: usize) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1048576 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.2} MB", n as f64 / 1048576.0),
    }
}

pub fn checker(p: &Painter, rect: Rect, th: &Theme) {
    let step = 8.0;
    p.rect_filled(rect, 0.0, th.check_a);
    let clip = p.clip_rect().intersect(rect);
    let (x0, y0) = (((clip.left() - rect.left()) / step).floor() as i32, ((clip.top() - rect.top()) / step).floor() as i32);
    let (x1, y1) = (((clip.right() - rect.left()) / step).ceil() as i32, ((clip.bottom() - rect.top()) / step).ceil() as i32);
    let mut mesh = egui::Mesh::default();
    for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|(x, y)| (x + y) % 2 == 0) {
        let cell = Rect::from_min_size(pos2(rect.left() + x as f32 * step, rect.top() + y as f32 * step), Vec2::splat(step)).intersect(rect);
        mesh.add_colored_rect(cell, th.check_b);
    }

    p.add(mesh);
}
