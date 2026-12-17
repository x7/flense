use std::sync::Arc;

use egui::epaint::text::{FontData, FontDefinitions, FontFamily, FontTweak, HintingTarget, SmoothHinting};
use egui::{Color32, Context, CornerRadius, FontId, Stroke, Vec2};

pub const UI: f32 = 13.0;
pub const SMALL: f32 = 11.5;
pub const MONO: f32 = 13.0;
pub const LEAD: f32 = 21.0;
pub const TOP: f32 = 38.0;
pub const HEAD: f32 = 34.0;
pub const FOOT: f32 = 24.0;
pub const ROW: f32 = 23.0;
pub const CTRL: f32 = 24.0;
pub const PAD: f32 = 12.0;
pub const CURVE: f32 = 4.0;
pub const QUICK: f32 = 0.12;

#[derive(Clone, Copy, PartialEq)]
pub struct Syntax {
    pub word: Color32,
    pub modifier: Color32,
    pub kind: Color32,
    pub iface: Color32,
    pub native: Color32,
    pub call: Color32,
    pub param: Color32,
    pub value: Color32,
    pub string: Color32,
    pub note: Color32,
    pub mark: Color32,
    pub path: Color32,
    pub prop: Color32,
    pub text: Color32,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Inks {
    pub shape: Color32,
    pub sprite: Color32,
    pub image: Color32,
    pub sound: Color32,
    pub button: Color32,
    pub text: Color32,
    pub plain: Color32,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub bar: Color32,
    pub panel: Color32,
    pub editor: Color32,
    pub popup: Color32,
    pub button: Color32,
    pub head: Color32,
    pub stage: Color32,
    pub field: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub selected: Color32,
    pub current: Color32,
    pub guide: Color32,
    pub marked: Color32,
    pub line: Color32,
    pub edge: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub red: Color32,
    pub green: Color32,
    pub amber: Color32,
    pub check_a: Color32,
    pub check_b: Color32,
    pub code: Syntax,
    pub ink: Inks,
}

fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub fn pick<T>(on: bool, a: T, b: T) -> T {
    match on {
        true => a,
        false => b,
    }
}

pub fn blend(a: Color32, b: Color32, k: f32) -> Color32 {
    a.lerp_to_gamma(b, k)
}

impl Theme {
    pub fn dark() -> Theme {
        Theme {
            dark: true,
            bar: hex(0x25282d),
            panel: hex(0x1f2226),
            editor: hex(0x191b1f),
            popup: hex(0x272a30),
            button: hex(0x2d3138),
            head: hex(0xe2563f),
            stage: hex(0x131518),
            field: hex(0x17191d),
            hover: hex(0x292d33),
            pressed: hex(0x343941),
            selected: hex(0x2e3f53),
            current: hex(0x202328),
            guide: hex(0x2a2e34),
            marked: hex(0x2f4a68),
            line: hex(0x2d3137),
            edge: hex(0x3a3f47),
            text: hex(0xd9dce1),
            dim: hex(0xa3a9b3),
            faint: hex(0x79808b),
            accent: hex(0x4a7eae),
            on_accent: hex(0xffffff),
            red: hex(0xf07a6c),
            green: hex(0x7fb88a),
            amber: hex(0xd9a962),
            check_a: hex(0x34373c),
            check_b: hex(0x3d4046),
            code: Syntax {
                word: hex(0xe08d74),
                modifier: hex(0xb08a80),
                kind: hex(0x86bdd3),
                iface: hex(0x86c5a9),
                native: hex(0x7f9fc8),
                call: hex(0xe3cd98),
                param: hex(0xbcb3d8),
                value: hex(0xd7a667),
                string: hex(0xa3bf84),
                note: hex(0x6e7682),
                mark: hex(0x858c97),
                path: hex(0xa7adb7),
                prop: hex(0xc3c8d0),
                text: hex(0xdde0e5),
            },
            ink: Inks { shape: hex(0xc4a26d), sprite: hex(0x8fa6d2), image: hex(0x86b08c), sound: hex(0x74b0ad), button: hex(0xc08f99), text: hex(0xaab0ba), plain: hex(0x8b929d) },
        }
    }

    pub fn light() -> Theme {
        Theme {
            dark: false,
            bar: hex(0xe4e6e9),
            panel: hex(0xeff1f3),
            editor: hex(0xfcfcfd),
            popup: hex(0xfbfbfc),
            button: hex(0xfafbfc),
            head: hex(0xc93f2b),
            stage: hex(0xd3d6da),
            field: hex(0xfdfdfe),
            hover: hex(0xe1e4e8),
            pressed: hex(0xd3d7dc),
            selected: hex(0xc9dbec),
            current: hex(0xf3f5f7),
            guide: hex(0xe3e6ea),
            marked: hex(0xbfd7ee),
            line: hex(0xd5d9de),
            edge: hex(0xc0c6cd),
            text: hex(0x1f242b),
            dim: hex(0x4f5762),
            faint: hex(0x6f7783),
            accent: hex(0x2f6c9f),
            on_accent: hex(0xffffff),
            red: hex(0xb8301f),
            green: hex(0x2c7a46),
            amber: hex(0x8d6110),
            check_a: hex(0xffffff),
            check_b: hex(0xeceef0),
            code: Syntax {
                word: hex(0xae3f22),
                modifier: hex(0x8f6256),
                kind: hex(0x1f6a86),
                iface: hex(0x22764f),
                native: hex(0x3b62a0),
                call: hex(0x7a5b0c),
                param: hex(0x6a55a3),
                value: hex(0x9a5a0a),
                string: hex(0x4a7020),
                note: hex(0x7c848f),
                mark: hex(0x69717c),
                path: hex(0x4f5762),
                prop: hex(0x38404a),
                text: hex(0x1f242b),
            },
            ink: Inks { shape: hex(0x92691c), sprite: hex(0x45639f), image: hex(0x3a7a45), sound: hex(0x23746f), button: hex(0xa04d5f), text: hex(0x5b636e), plain: hex(0x6a727d) },
        }
    }

    pub fn apply(&self, ctx: &Context) {
        ctx.set_theme(pick(self.dark, egui::Theme::Dark, egui::Theme::Light));
        let mut style = (*ctx.global_style()).clone();
        let v = &mut style.visuals;
        *v = pick(self.dark, egui::Visuals::dark(), egui::Visuals::light());
        v.panel_fill = self.panel;
        v.window_fill = self.popup;
        v.extreme_bg_color = self.field;
        v.faint_bg_color = self.hover;
        v.window_stroke = Stroke::new(1.0, self.edge);
        v.window_corner_radius = CornerRadius::same(6);
        v.menu_corner_radius = CornerRadius::same(5);
        v.window_shadow = egui::Shadow { offset: [0, 10], blur: 28, spread: 0, color: Color32::from_black_alpha(pick(self.dark, 130, 46)) };
        v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(pick(self.dark, 100, 34)) };
        v.selection.bg_fill = self.marked;
        v.selection.stroke = Stroke::new(1.0, self.text);
        v.hyperlink_color = self.accent;
        v.text_cursor.stroke = Stroke::new(1.5, self.head);
        v.override_text_color = Some(self.text);
        v.weak_text_color = Some(self.faint);
        v.text_options.subpixel_binning = false;
        v.indent_has_left_vline = false;

        let r = CornerRadius::same(CURVE as u8);
        let w = &mut v.widgets;
        for (state, fill, line) in [
            (&mut w.noninteractive, self.panel, self.line),
            (&mut w.inactive, self.field, self.line),
            (&mut w.hovered, self.hover, self.edge),
            (&mut w.active, self.pressed, self.accent),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, line);
            state.fg_stroke = Stroke::new(1.0, self.text);
            state.corner_radius = r;
            state.expansion = 0.0;
        }

        w.noninteractive.fg_stroke = Stroke::new(1.0, self.dim);
        w.hovered.fg_stroke = Stroke::new(1.0, self.faint);
        w.active.fg_stroke = Stroke::new(1.0, self.accent);
        w.open = w.active;
        w.open.weak_bg_fill = self.selected;
        w.open.bg_fill = self.selected;

        let s = &mut style.spacing;
        s.item_spacing = Vec2::new(6.0, 5.0);
        s.button_padding = Vec2::new(8.0, 2.0);
        s.interact_size = Vec2::new(CTRL, CTRL);
        s.menu_margin = egui::Margin::same(4);
        s.menu_spacing = 3.0;
        s.window_margin = egui::Margin::same(16);
        s.tooltip_width = 420.0;
        s.scroll = egui::style::ScrollStyle::thin();
        s.scroll.bar_width = 10.0;
        s.scroll.floating_width = 8.0;
        s.scroll.floating_allocated_width = 0.0;
        s.scroll.handle_min_length = 32.0;
        s.scroll.foreground_color = true;
        s.scroll.dormant_background_opacity = 0.0;
        s.scroll.active_background_opacity = 0.0;
        s.scroll.interact_background_opacity = 0.0;
        s.scroll.dormant_handle_opacity = 0.16;
        s.scroll.active_handle_opacity = 0.26;
        s.scroll.interact_handle_opacity = 0.46;
        s.scroll.fade.strength = 0.0;
        s.icon_width = 14.0;
        s.icon_width_inner = 8.0;
        s.combo_height = 320.0;

        style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(UI));
        style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(UI));
        style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(SMALL));
        style.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(MONO));
        style.text_styles.insert(egui::TextStyle::Heading, strong(15.0));
        style.interaction.selectable_labels = false;
        style.interaction.tooltip_delay = 0.45;
        style.animation_time = QUICK;
        ctx.set_style_of(egui::Theme::Dark, style.clone());
        ctx.set_style_of(egui::Theme::Light, style);
    }
}

fn crisp() -> FontTweak {
    let smooth = SmoothHinting { light: true, symmetric_rendering: false, preserve_linear_metrics: true };

    FontTweak { hinting: Some(true), hinting_target: HintingTarget::Smooth(smooth), subpixel_binning: Some(false), ..Default::default() }
}

pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8]| {
        fonts.font_data.insert(name.to_string(), Arc::new(FontData::from_static(bytes).tweak(crisp())));
    };
    add("sans", include_bytes!("../assets/fonts/PublicSans-Regular.ttf"));
    add("sans-strong", include_bytes!("../assets/fonts/PublicSans-SemiBold.ttf"));
    add("mono", include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"));

    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "sans".into());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    let rest: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.insert(FontFamily::Name("strong".into()), [vec!["sans-strong".to_string()], rest].concat());
    ctx.set_fonts(fonts);
}

pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("strong".into()))
}
