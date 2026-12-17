use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use egui::{Align2, Color32, FontId, Galley, Key, Modifiers, Rect, Shape, Stroke, Ui, pos2, vec2};
use flense_core::classes::path_of;
use flense_core::script::parse::parse;
use flense_core::script::index::Script;
use swf::avm2::types::{Index, Method};

use crate::app::{Act, Cx};
use crate::glyph;
use crate::crumbs;
use crate::paint::{depths, highlight};
use crate::session::{Session, View};
use crate::theme::{HEAD, LEAD, SMALL, Theme, pick};
use crate::widgets::{Look, button, combo, icon, item, label, rule, search, small, toggle_row, tool};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Mode {
    #[default]
    Source,
    Pcode,
}

type Key3 = (String, Mode, usize);

struct Shaped {
    key: u64,
    galley: Arc<Galley>,
    depths: Arc<Vec<u8>>,
}

#[derive(Default)]
pub struct Code {
    pub mode: Mode,
    method: usize,
    loaded: Option<(u64, Key3)>,
    methods: Vec<(String, Option<Index<Method>>, String)>,
    text: String,
    orig: String,
    drafts: HashMap<Key3, String>,
    pub error: Option<String>,
    find: String,
    finding: bool,
    hit: usize,
    hits: Vec<usize>,
    searched: String,
    move_to: bool,
    pub jump: Option<usize>,
    word: String,
    shape: Option<Shaped>,
    pub spot: Option<(usize, usize, usize)>,
    scroll: Option<f32>,
}

fn hash_of(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);

    h.finish()
}

impl Code {
    pub fn reshape(&mut self) {
        self.shape = None;
    }

    pub fn dirty(&self) -> bool {
        self.text != self.orig
    }

    fn key(&self, path: &str) -> Key3 {
        (path.to_string(), self.mode, self.method)
    }

    fn stash(&mut self) {
        if let Some((_, k)) = self.loaded.take() {
            match self.text != self.orig {
                true => self.drafts.insert(k, std::mem::take(&mut self.text)),
                false => self.drafts.remove(&k),
            };
        }
    }

    fn load(&mut self, p: &crate::session::Parsed, stamp: u64, s: &Script) {
        let same = self.loaded.as_ref().is_some_and(|(_, k)| k.0 == s.path);
        self.stash();
        if !same {
            self.method = 0;
            self.error = None;
            self.hits.clear();
            self.searched.clear();
        }

        self.methods.clear();
        let made = match self.mode {
            Mode::Source => p.scripts.source(&p.doc, s),
            Mode::Pcode => p.scripts.pcode(&p.doc, s).map(|list| {
                self.methods = list;
                self.method = self.method.min(self.methods.len().saturating_sub(1));

                self.methods.get(self.method).map(|m| m.2.clone()).unwrap_or_default()
            }),
        };
        self.orig = made.unwrap_or_else(|e| format!("// {e}"));
        let key = self.key(&s.path);
        self.text = self.drafts.remove(&key).unwrap_or_else(|| self.orig.clone());
        self.loaded = Some((stamp, key));
    }

    fn search_again(&mut self) {
        self.hits.clear();
        self.searched = self.find.clone();
        if self.find.is_empty() {
            return;
        }

        let (low, want) = (self.text.to_lowercase(), self.find.to_lowercase());
        let mut chars = 0;
        let mut last = 0;
        for (at, _) in low.match_indices(&want).take(5000) {
            chars += low[last..at].chars().count();
            last = at;
            self.hits.push(chars);
        }

        self.hit = self.hit.min(self.hits.len().saturating_sub(1));
    }
}

pub fn show(ui: &mut Ui, cx: &mut Cx, s: &mut Session, path: &str) {
    let th = cx.th;
    let script = match s.script(path) {
        Some(x) => x.clone(),
        None => return,
    };
    let want = (s.stamp, s.code.key(path));
    if s.code.loaded.as_ref() != Some(&want) {
        let p = s.p.clone();
        s.code.load(&p, s.stamp, &script);
    }

    crumbs::bar(ui, cx, s, |ui, cx, s| tools(ui, cx, s, &script));
    if s.code.finding {
        egui::Panel::top("code-find").exact_size(HEAD).frame(egui::Frame::NONE.fill(th.panel)).show_separator_line(false).show(ui, |ui| find_bar(ui, cx, s));
    }

    if let Some(e) = s.code.error.clone() {
        egui::Panel::bottom("code-error").frame(egui::Frame::NONE.fill(th.panel).inner_margin(egui::Margin::symmetric(12, 8))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (at, _) = ui.allocate_exact_size(vec2(16.0, 20.0), egui::Sense::hover());
                icon(ui.painter(), at.center(), glyph::CIRCLE_ALERT, th.red);
                label(ui, e, th.text);
            });
        });
    }

    editor(ui, cx, s);
    let save = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
    if save && s.code.dirty() {
        cx.acts.push(Act::ApplyCode);
    }

    if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
        s.code.finding = true;
        cx.focus_find = true;
        let w = s.code.word.clone();
        if !w.is_empty() && w.len() < 60 {
            s.code.find = w;
        }
    }
}

pub fn apply(s: &mut Session) {
    let path = match &s.view {
        View::Script(p) => p.clone(),
        _ => return,
    };
    let script = match s.script(&path) {
        Some(x) => x.clone(),
        None => return,
    };
    let (mode, text) = (s.code.mode, s.code.text.clone());
    let method = s.code.methods.get(s.code.method).and_then(|m| m.1);
    let next = parse(&text).ok().and_then(|p| path_of(&p)).map(|n| n.replace('.', "/"));
    let done = s.edit("Edit script", |d, all| match mode {
        Mode::Source => d.put_source(all, &script, &text),
        Mode::Pcode => d.put_pcode(all, &script, method, &text),
    });
    s.code.error = done.err().map(|e| e.to_string());
    if s.code.error.is_none() {
        s.code.orig = s.code.text.clone();
    }

    if let Some(n) = next.filter(|n| s.script(&path).is_none() && s.script(n).is_some()) {
        s.go(View::Script(n));
    }
}

fn tools(ui: &mut Ui, cx: &mut Cx, s: &mut Session, script: &Script) {
    let th = cx.th;
    if tool(ui, &th, glyph::DOWNLOAD, "Export this script", true, false).clicked() {
        cx.acts.push(Act::ExportScripts(vec![script.path.clone()]));
    }

    if tool(ui, &th, glyph::SEARCH, "Find in this script (Ctrl+F)", true, s.code.finding).clicked() {
        s.code.finding = !s.code.finding;
        cx.focus_find = s.code.finding;
    }

    ui.add_space(4.0);
    if toggle_row(ui, &th, &mut s.code.mode, &[(Mode::Source, "ActionScript"), (Mode::Pcode, "P-code")]) {
        s.code.error = None;
    }

    if s.code.mode == Mode::Pcode && s.code.methods.len() > 1 {
        let names: Vec<String> = s.code.methods.iter().map(|m| m.0.clone()).collect();
        let all: Vec<usize> = (0..names.len()).collect();
        combo(ui, "method", &mut s.code.method, &all, |i| names.get(i).cloned().unwrap_or_default(), 180.0);
    }

    if !s.code.dirty() {
        return;
    }

    ui.add_space(4.0);
    if button(ui, &th, None, "Apply", Look::Main, true).on_hover_text("Ctrl+Enter").clicked() {
        cx.acts.push(Act::ApplyCode);
    }

    if button(ui, &th, None, "Revert", Look::Plain, true).clicked() {
        s.code.text = s.code.orig.clone();
        s.code.error = None;
    }
}

fn find_bar(ui: &mut Ui, cx: &mut Cx, s: &mut Session) {
    let th = cx.th;
    rule(ui, &th, ui.max_rect());
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add_space(8.0);
        let r = search(ui, &th, &mut s.code.find, "Find in this script", 280.0);
        if std::mem::take(&mut cx.focus_find) {
            r.request_focus();
        }

        if s.code.find != s.code.searched {
            s.code.search_again();
            s.code.hit = 0;
            s.code.move_to = !s.code.hits.is_empty();
        }

        let n = s.code.hits.len();
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let back = ui.input(|i| i.modifiers.shift);
        let up = tool(ui, &th, glyph::CHEVRON_UP, "Previous (Shift+Enter)", n > 0, false).clicked();
        let down = tool(ui, &th, glyph::CHEVRON_DOWN, "Next (Enter)", n > 0, false).clicked();
        if n > 0 && (down || (enter && !back)) {
            s.code.hit = (s.code.hit + 1) % n;
            s.code.move_to = true;
        }

        if n > 0 && (up || (enter && back)) {
            s.code.hit = (s.code.hit + n - 1) % n;
            s.code.move_to = true;
        }

        if enter {
            r.request_focus();
        }

        let text = match (n, s.code.find.is_empty()) {
            (_, true) => String::new(),
            (0, _) => "No results".into(),
            _ => format!("{} of {n}", s.code.hit + 1),
        };
        ui.add_space(4.0);
        small(ui, text, pick(n == 0, th.red, th.dim));
        let close = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(4.0);

            tool(ui, &th, glyph::X, "Close (Esc)", true, false).clicked()
        }).inner;
        if close || ui.input(|i| i.key_pressed(Key::Escape)) {
            s.code.finding = false;
            s.code.find.clear();
            s.code.search_again();
        }
    });
}

fn word_at(text: &str, idx: usize) -> String {
    let c: Vec<char> = text.chars().skip(idx.saturating_sub(80)).take(160).collect();
    let at = idx.min(80).min(c.len());
    let ok = |ch: &char| ch.is_alphanumeric() || matches!(ch, '_' | '$');
    let start = (0..at).rev().find(|i| !ok(&c[*i])).map(|i| i + 1).unwrap_or(0);
    let end = (at..c.len()).find(|i| !ok(&c[*i])).unwrap_or(c.len());

    c[start..end].iter().collect()
}

pub fn home_of(s: &Session, word: &str) -> Option<String> {
    if word.is_empty() {
        return None;
    }

    s.p.scripts.list.iter().find(|x| x.path.rsplit('/').next() == Some(word)).map(|x| x.path.clone())
}

type Layouter<'a> = dyn FnMut(&Ui, &dyn egui::TextBuffer, f32) -> Arc<Galley> + 'a;

const ABOVE: i8 = 10;

fn area_of(ui: &mut Ui, buf: &mut dyn egui::TextBuffer, id: egui::Id, gutter: f32, layouter: &mut Layouter) -> egui::text_edit::TextEditOutput {
    let room = ui.available_size();
    let margin = egui::Margin { left: gutter as i8, right: 40, top: ABOVE, bottom: 80 };
    let mut layouter = |ui: &Ui, b: &dyn egui::TextBuffer, w: f32| layouter(ui, b, w);

    egui::TextEdit::multiline(buf).id(id).code_editor().lock_focus(true).frame(egui::Frame::NONE.inner_margin(margin)).desired_width(room.x).min_size(room).layouter(&mut layouter).show(ui)
}

fn indent_at(text: &str, at: usize) -> String {
    let head: String = text.chars().take(at).collect();
    let line = head.rsplit('\n').next().unwrap_or("");
    let lead: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    let deeper = match line.trim_end().ends_with('{') {
        true => "    ",
        false => "",
    };

    format!("\n{lead}{deeper}")
}

fn keep_indent(ui: &Ui, id: egui::Id, text: &str) {
    let cursor = egui::TextEdit::load_state(ui.ctx(), id).and_then(|s| s.cursor.char_range());
    let at = match cursor.filter(|_| ui.memory(|m| m.has_focus(id))) {
        Some(c) => c.primary.index.0.min(c.secondary.index.0),
        None => return,
    };
    ui.input_mut(|i| {
        let enter = |e: &egui::Event| matches!(e, egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none());
        for e in i.events.iter_mut().filter(|e| enter(e)) {
            let lead = indent_at(text, at);
            if lead.len() > 1 {
                *e = egui::Event::Text(lead);
            }
        }
    });
}

fn editor(ui: &mut Ui, cx: &mut Cx, s: &mut Session) {
    let th = cx.th;
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, th.editor);
    let behind = ui.painter().with_clip_rect(full).add(Shape::Noop);
    let pcode = s.code.mode == Mode::Pcode;
    let lines = s.code.text.lines().count().max(1);
    let gutter = (lines.to_string().len().max(2) as f32 * 7.2 + 38.0).round();
    let id = egui::Id::unique(("code", s.id));
    let mut text = std::mem::take(&mut s.code.text);
    keep_indent(ui, id, &text);
    let mut shape = s.code.shape.take();
    let mut area = egui::ScrollArea::both().id_salt(("code-scroll", s.id)).auto_shrink([false, false]);
    if let Some(y) = s.code.scroll.take() {
        area = area.vertical_scroll_offset((y - full.height() / 3.0).max(0.0)).horizontal_scroll_offset(0.0);
    }

    let shown = area.show(ui, |ui| {
        let pick = &mut ui.visuals_mut().selection;
        pick.bg_fill = Color32::TRANSPARENT;
        pick.stroke.color = Color32::TRANSPARENT;
        let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _: f32| {
            let h = hash_of((buf.as_str(), th.dark, pcode, ui.ctx().pixels_per_point().to_bits()));
            let known = shape.as_ref().filter(|x| x.key == h).map(|x| x.galley.clone());

            known.unwrap_or_else(|| {
                let g = ui.fonts_mut(|f| f.layout_job(highlight(&th, buf.as_str(), pcode)));
                shape = Some(Shaped { key: h, galley: g.clone(), depths: Arc::new(depths(buf.as_str())) });

                g
            })
        };

        area_of(ui, &mut text, id, gutter, &mut layouter)
    });
    let out = shown.inner;
    let seen = shown.inner_rect;
    s.code.text = text;
    let (guides, whole) = shape.as_ref().map(|x| (x.depths.clone(), x.galley.clone())).unwrap_or_else(|| (Arc::default(), out.galley.clone()));
    s.code.shape = shape;
    if out.response.response.changed() && !s.code.find.is_empty() {
        s.code.search_again();
    }

    let r = out.response.response;
    s.code.spot = out.cursor_range.map(|c| {
        let at = out.galley.layout_from_cursor(c.primary);

        (at.row, at.column.0, c.primary.index.0.abs_diff(c.secondary.index.0))
    });
    let picked = out.cursor_range.filter(|c| !c.is_empty());
    let plot = Plot { th, g: &out.galley, at: out.galley_pos, seen, gutter, row: s.code.spot.map(|x| x.0).filter(|_| picked.is_none()) };
    let mut under = Vec::new();
    plot.current(&mut under);
    let bands = picked.map(|c| plot.picked(&c)).unwrap_or_default();
    under.extend(bands.iter().map(|b| Shape::rect_filled(*b, 0.0, th.marked)));
    plot.guides(&mut under, &guides);
    plot.marks(ui, s, &mut under);
    ui.painter().set(behind, Shape::Vec(under));
    for b in bands.iter().map(|b| b.intersect(seen)).filter(|b| b.is_positive()) {
        ui.painter().with_clip_rect(b).galley(out.galley_pos, whole.clone(), th.text);
    }

    plot.numbers(ui);
    if let Some(c) = out.cursor_range {
        s.code.word = match c.is_empty() {
            true => word_at(&s.code.text, c.primary.index.0),
            false => c.slice_str(&s.code.text).to_string(),
        };
    }

    if let Some(line) = s.code.jump.take() {
        let at = s.code.text.split('\n').take(line).map(|l| l.chars().count() + 1).sum::<usize>();
        let len = s.code.text.split('\n').nth(line).map(|l| l.chars().count()).unwrap_or(0);
        let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(at), CCursor::new(at + len))));
        st.store(ui.ctx(), id);
        r.request_focus();
        s.code.scroll = Some(line as f32 * LEAD);
        ui.ctx().request_repaint();
    }

    let word = s.code.word.clone();
    let home = home_of(s, &word);
    if r.clicked() && ui.input(|i| i.modifiers.command) {
        cx.acts.extend(home.clone().map(|p| Act::Go(View::Script(p))));
    }

    r.context_menu(|ui| {
        ui.set_width(250.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        if let Some(p) = &home {
            if item(ui, &format!("Go to {word}"), "Ctrl+Click") {
                cx.acts.push(Act::Go(View::Script(p.clone())));
            }
        }

        if !word.is_empty() && word.len() < 60 && item(ui, &format!("Find \"{}\" in all scripts", word.lines().next().unwrap_or("")), "") {
            cx.acts.push(Act::FindAll(word.clone()));
        }

        if item(ui, "Copy whole script", "") {
            ui.ctx().copy_text(s.code.text.clone());
        }
    });
}

struct Plot<'a> {
    th: Theme,
    g: &'a Galley,
    at: egui::Pos2,
    seen: Rect,
    gutter: f32,
    row: Option<usize>,
}

impl Plot<'_> {
    fn rows(&self) -> std::ops::Range<usize> {
        let first = ((self.seen.top() - self.at.y) / LEAD).floor().max(0.0) as usize;
        let last = (((self.seen.bottom() - self.at.y) / LEAD).ceil().max(0.0) as usize).min(self.g.rows.len());

        first.min(last)..last
    }

    fn band(&self, i: usize) -> Rect {
        Rect::from_min_size(pos2(self.seen.left(), self.at.y + self.g.rows[i].rect().top()), vec2(self.seen.width(), LEAD))
    }

    fn picked(&self, c: &CCursorRange) -> Vec<Rect> {
        let [from, to] = c.sorted_cursors().map(|c| self.g.pos_from_cursor(c).translate(self.at.to_vec2()));
        let lines = |top: f32, bottom: f32| self.g.rows.iter().map(|r| r.rect().translate(self.at.to_vec2())).filter(move |r| r.center().y > top && r.center().y < bottom);
        let end = |r: Rect| r.right() + 6.0;
        if from.center().y == to.center().y {
            return vec![Rect::from_min_max(from.left_top(), to.right_bottom())];
        }

        let first = lines(from.top(), from.bottom()).map(|r| Rect::from_min_max(from.left_top(), pos2(end(r), r.bottom())));
        let middle = lines(from.bottom(), to.top()).map(|r| Rect::from_min_max(pos2(self.at.x, r.top()), pos2(end(r), r.bottom())));
        let last = Rect::from_min_max(pos2(self.at.x, to.top()), to.right_bottom());

        first.chain(middle).chain([last]).filter(|r| r.intersects(self.seen)).collect()
    }

    fn current(&self, under: &mut Vec<Shape>) {
        if let Some(i) = self.row.filter(|i| *i < self.g.rows.len()) {
            under.push(Shape::rect_filled(self.band(i), 0.0, self.th.current));
        }
    }

    fn guides(&self, under: &mut Vec<Shape>, depths: &[u8]) {
        let step = self.g.rows.iter().find_map(|r| r.row.glyphs.first()).map(|g| g.advance_width).unwrap_or(7.8) * 4.0;
        let left = self.seen.left() + self.gutter - 8.0;
        for i in self.rows() {
            let band = self.band(i);
            for d in 0..depths.get(i).copied().unwrap_or(0) {
                let x = (self.at.x + d as f32 * step).round() + 0.5;
                if x > left {
                    under.push(Shape::vline(x, band.y_range(), Stroke::new(1.0, self.th.guide)));
                }
            }
        }
    }

    fn marks(&self, ui: &Ui, s: &mut Session, under: &mut Vec<Shape>) {
        let n = s.code.find.chars().count();
        for (i, h) in s.code.hits.iter().enumerate().filter(|_| n > 0) {
            let a = self.g.pos_from_cursor(CCursor::new(*h));
            let b = self.g.pos_from_cursor(CCursor::new(*h + n));
            let r = Rect::from_min_max(a.min, pos2(b.right().max(a.left() + 2.0), a.bottom())).translate(self.at.to_vec2());
            let now = i == s.code.hit;
            if r.intersects(self.seen) {
                let line = Stroke::new(1.0, self.th.amber.gamma_multiply(pick(now, 0.9, 0.0)));
                under.push(Shape::Rect(egui::epaint::RectShape::new(r.shrink2(vec2(0.0, 1.0)), 2.0, self.th.amber.gamma_multiply(pick(now, 0.34, 0.18)), line, egui::StrokeKind::Inside)));
            }

            if now && s.code.move_to {
                s.code.scroll = Some(r.center().y - self.at.y);
                ui.ctx().request_repaint();
            }
        }

        s.code.move_to = false;
    }

    fn numbers(&self, ui: &Ui) {
        let p = ui.painter().with_clip_rect(self.seen);
        let side = self.seen.with_max_x(self.seen.left() + self.gutter - 8.0);
        p.rect_filled(side, 0.0, self.th.editor);
        for i in self.rows() {
            let on = self.row == Some(i);
            let band = self.band(i);
            if on {
                p.rect_filled(band.intersect(side), 0.0, self.th.current);
            }

            p.text(pos2(side.right() - 10.0, band.center().y), Align2::RIGHT_CENTER, i + 1, FontId::monospace(SMALL), pick(on, self.th.text, self.th.faint.gamma_multiply(0.8)));
        }
    }
}
