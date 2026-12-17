use std::collections::{HashMap, HashSet};

use egui::{Context, Key, ScrollArea, Ui, vec2};
use flash_lso::types::{AMFVersion, Element, Value};
use flense_core::cookie::{self, Cookie};

use crate::app::{Act, Cx};
use crate::dialogs::{footer, window};
use crate::glyph;
use crate::theme::{Theme, pick};
use crate::widgets::{Look, button, check, combo, field, label, small, tool};

const WIDE: f32 = 620.0;
const MOST: usize = 500;
const CELL: f32 = 260.0;
const KIND: f32 = 84.0;

#[derive(Default)]
struct Rows {
    open: HashSet<String>,
    texts: HashMap<String, (String, bool)>,
    adding: Option<(String, String, &'static str)>,
    linked: bool,
    version: Option<AMFVersion>,
    changed: bool,
}

pub struct CookieDlg {
    cookie: Cookie,
    rows: Rows,
    ask: bool,
    error: String,
}

fn holds(v: &mut Value) -> Option<usize> {
    let list = cookie::fields(v).map(|l| l.len());
    let more = cookie::items(v).map(|l| l.len());
    let set = cookie::fixed(v).len();
    let any = list.is_some() || more.is_some() || set > 0;

    any.then(|| list.unwrap_or(0) + more.unwrap_or(0) + set)
}

impl Rows {
    fn value(&mut self, ui: &mut Ui, th: &Theme, key: &str, v: &mut Value) {
        if let Value::Bool(b) = v {
            self.changed |= check(ui, th, b, pick(*b, "yes", "no"), true).changed();
            return;
        }

        let now = match cookie::text(v) {
            Some(t) => t,
            None => return,
        };
        let (mut text, bad) = self.texts.get(key).cloned().unwrap_or((now, false));
        let r = field(ui, th, &mut text, "", 260.0);
        if r.changed() {
            let fits = cookie::put(v, &text).is_ok();
            self.changed |= fits;
            self.texts.insert(key.to_string(), (text, !fits));
        }

        if r.lost_focus() && !bad {
            self.texts.remove(key);
        }

        if bad {
            small(ui, "doesn't fit", th.red);
        }
    }

    fn row(&mut self, ui: &mut Ui, th: &Theme, key: &str, name: &str, v: &mut Value, can_drop: bool) -> bool {
        let depth = key.matches('/').count() as f32 - 1.0;
        let count = holds(v);
        let mut drop = false;
        ui.horizontal(|ui| {
            ui.set_height(26.0);
            ui.add_space(depth * 16.0);
            let open = self.open.contains(key);
            match count {
                Some(_) if tool(ui, th, pick(open, glyph::CHEVRON_DOWN, glyph::CHEVRON_RIGHT), pick(open, "Close", "Open"), true, false).clicked() => {
                    if !self.open.remove(key) {
                        self.open.insert(key.to_string());
                    }
                }
                Some(_) => {}
                None => ui.add_space(26.0),
            }

            ui.allocate_ui_with_layout(vec2((170.0 - depth * 16.0).max(60.0), 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(name).color(th.text)).truncate());
                ui.add_space(ui.available_width());
            });
            let cell = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(vec2(CELL, 24.0), cell, |ui| {
                ui.set_min_width(CELL);
                self.value(ui, th, key, v);
            });
            let note = match count {
                Some(n) => format!("{} of {n}", cookie::kind(v)),
                None => cookie::kind(v).to_string(),
            };
            ui.allocate_ui_with_layout(vec2(KIND, 24.0), cell, |ui| {
                ui.set_min_width(KIND);
                small(ui, note, th.faint);
            });
            if cookie::fields(v).is_some() && tool(ui, th, glyph::PLUS, "Add a value", true, false).clicked() {
                self.open.insert(key.to_string());
                self.adding = Some((key.to_string(), String::new(), cookie::KINDS[0]));
            }

            let free = can_drop && (count.is_none() || !self.linked);
            drop = free && tool(ui, th, glyph::TRASH, "Remove", true, false).clicked();
        });
        if count.is_some() && self.open.contains(key) {
            self.inside(ui, th, key, v);
        }

        drop
    }

    fn inside(&mut self, ui: &mut Ui, th: &Theme, key: &str, v: &mut Value) {
        for (i, (n, x)) in cookie::fixed(v).into_iter().enumerate().take(MOST) {
            self.row(ui, th, &format!("{key}/={i}"), &n, x, false);
        }

        if let Some(l) = cookie::items(v) {
            for (i, x) in l.iter_mut().enumerate().take(MOST) {
                self.row(ui, th, &format!("{key}/#{i}"), &i.to_string(), x, false);
            }

            if l.len() > MOST {
                small(ui, format!("{} more aren't shown", l.len() - MOST), th.faint);
            }
        }

        if let Some(l) = cookie::fields(v) {
            self.list(ui, th, key, l);
        }
    }

    fn list(&mut self, ui: &mut Ui, th: &Theme, key: &str, l: &mut Vec<Element>) {
        let mut gone = None;
        for (i, e) in l.iter_mut().enumerate() {
            if self.row(ui, th, &format!("{key}/{i}"), &e.name, &mut e.value, true) {
                gone = Some(i);
            }
        }

        if let Some(i) = gone {
            l.remove(i);
            self.texts.clear();
            self.changed = true;
        }

        self.adder(ui, th, key, l);
    }

    fn adder(&mut self, ui: &mut Ui, th: &Theme, key: &str, l: &mut Vec<Element>) {
        let mut add = match self.adding.take() {
            Some(a) if a.0 == key => a,
            other => {
                self.adding = other;
                return;
            }
        };
        let mut done = false;
        ui.horizontal(|ui| {
            ui.set_height(28.0);
            ui.add_space(key.matches('/').count() as f32 * 16.0 + 26.0);
            field(ui, th, &mut add.1, "Name", 160.0);
            combo(ui, "kind", &mut add.2, &cookie::KINDS, |k| k.to_string(), 110.0);
            let fresh = !add.1.is_empty() && !l.iter().any(|e| e.name == add.1);
            if button(ui, th, None, "Add", Look::Main, fresh).clicked() {
                l.push(Element::new(add.1.clone(), cookie::blank(add.2, self.version.unwrap_or(AMFVersion::AMF3))));
                self.changed = true;
                done = true;
            }

            done |= button(ui, th, None, "Cancel", Look::Plain, true).clicked();
        });
        if !done {
            self.adding = Some(add);
        }
    }
}

impl CookieDlg {
    pub fn of(mut cookie: Cookie) -> CookieDlg {
        let rows = Rows { linked: cookie.linked(), version: Some(cookie.lso.header.format_version), ..Default::default() };

        CookieDlg { cookie, rows, ask: false, error: String::new() }
    }

    pub fn show(&mut self, ctx: &Context, cx: &mut Cx) -> bool {
        let th = cx.th;
        let name = self.cookie.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut left = false;
        let keep = window(ctx, &th, &name, WIDE, |ui| {
            ui.horizontal(|ui| {
                small(ui, format!("Flash save file \"{}\"", self.cookie.lso.header.name), th.dim);
                if tool(ui, &th, glyph::PLUS, "Add a value", true, false).clicked() {
                    self.rows.adding = Some((String::new(), String::new(), cookie::KINDS[0]));
                }
            });
            let room = (ctx.content_rect().height() - 260.0).max(160.0);
            ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.rows.list(ui, &th, "", &mut self.cookie.lso.body);
            });
            ui.add_space(12.0);
            if !self.error.is_empty() {
                ui.add(egui::Label::new(egui::RichText::new(&self.error).color(th.red)).wrap());
                ui.add_space(8.0);
            }

            left = match self.ask {
                true => self.leave(ui, &th),
                false => self.foot(ui, cx),
            };

            true
        });
        let escape = !keep && ctx.input(|i| i.key_pressed(Key::Escape));
        if escape && self.rows.changed && !self.ask {
            self.ask = true;

            return true;
        }

        keep && !left
    }

    fn save(&mut self) -> bool {
        match self.cookie.save(&self.cookie.path) {
            Ok(()) => true,
            Err(e) => {
                self.error = e.to_string();
                self.ask = false;

                false
            }
        }
    }

    fn foot(&mut self, ui: &mut Ui, cx: &mut Cx) -> bool {
        let th = cx.th;
        let mut left = false;
        footer(ui, |ui| {
            let ready = self.rows.changed && !self.rows.texts.values().any(|t| t.1);
            if button(ui, &th, None, "Save", Look::Main, ready).clicked() {
                left = self.save();
            }

            if button(ui, &th, None, "Save as...", Look::Plain, true).clicked() {
                cx.acts.push(Act::SaveCookie(Box::new(self.cookie.clone())));
            }

            if button(ui, &th, None, "Close", Look::Plain, true).clicked() {
                self.ask = self.rows.changed;
                left = !self.rows.changed;
            }
        });

        left
    }

    fn leave(&mut self, ui: &mut Ui, th: &Theme) -> bool {
        let mut left = false;
        footer(ui, |ui| {
            if button(ui, th, None, "Save", Look::Main, true).clicked() {
                left = self.save();
            }

            left |= button(ui, th, None, "Don't save", Look::Plain, true).clicked();
            if button(ui, th, None, "Cancel", Look::Plain, true).clicked() {
                self.ask = false;
            }

            label(ui, "Save your changes?", th.text);
        });

        left
    }
}
