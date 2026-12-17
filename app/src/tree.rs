use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use egui::{Align2, Color32, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use flense_core::document::{Character, Kind};
use flense_core::script::index::Spot;

use crate::app::{Act, Cx};
use crate::glyph::{self, Glyph};
use crate::menus;
use crate::session::{Parsed, Session, View, icon_of, ink_of, plural, pretty, script_icon, script_ink};
use crate::theme::{ROW, SMALL, Theme, UI, pick};
use crate::widgets::{clipped, count_text, icon, list_row, search};

#[derive(Clone)]
enum What {
    Go(View),
    Folder,
}

#[derive(Clone)]
struct Row {
    depth: u8,
    icon: Glyph,
    ink: Color32,
    text: String,
    note: String,
    key: String,
    folder: bool,
    open: bool,
    id: Option<u16>,
    what: What,
}

#[derive(Default)]
pub struct Tree {
    pub filter: String,
    open: HashSet<String>,
    edits: u64,
    built: Option<(u64, u64, String, bool)>,
    rows: Arc<Vec<Row>>,
    pub follow: bool,
    wish: Option<String>,
}

#[derive(Default)]
struct Folder {
    folders: BTreeMap<String, Folder>,
    files: Vec<(String, String, bool)>,
}

fn order(name: &str) -> (u8, String, u32) {
    let kinds = ["frame_", "sprite_", "button_"];
    let rank = kinds.iter().position(|k| name.starts_with(k)).map(|i| i as u8 + 1).unwrap_or(0);
    let num: String = name.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();

    match rank {
        0 => (0, name.to_lowercase(), 0),
        _ => (rank, String::new(), num.parse().unwrap_or(0)),
    }
}

impl Folder {
    fn count(&self) -> usize {
        self.files.len() + self.folders.values().map(Folder::count).sum::<usize>()
    }
}

const DRAWN: [Kind; 8] = [Kind::Image, Kind::Shape, Kind::Morph, Kind::Sprite, Kind::Button, Kind::Text, Kind::EditText, Kind::Video];

pub fn drawable(k: Kind) -> bool {
    DRAWN.contains(&k)
}

pub fn holder(c: &Character) -> bool {
    c.kind == Kind::Sprite && c.name.as_ref().is_some_and(|n| n.starts_with("__Packages."))
}

pub fn small_pic(k: Kind) -> bool {
    drawable(k) && !matches!(k, Kind::Text | Kind::EditText)
}

struct Build<'a> {
    th: Theme,
    p: &'a Parsed,
    labels: &'a HashMap<u16, String>,
    filter: String,
    open: &'a HashSet<String>,
    rows: Vec<Row>,
}

impl Build<'_> {
    fn is_open(&self, key: &str) -> bool {
        !self.filter.is_empty() || self.open.contains(key)
    }

    fn fits(&self, text: &str) -> bool {
        self.filter.is_empty() || text.to_lowercase().contains(&self.filter)
    }

    fn all(&mut self) {
        if self.filter.is_empty() {
            self.rows.push(Row { depth: 0, icon: glyph::TIMELINE, ink: self.th.ink.plain, text: "Main timeline".into(), note: String::new(), key: "stage".into(), folder: false, open: false, id: None, what: What::Go(View::Stage) });
        }

        self.scripts();
        for k in [Kind::Image, Kind::Shape, Kind::Morph, Kind::Sprite, Kind::Button, Kind::Text, Kind::EditText, Kind::Font, Kind::Sound, Kind::Video, Kind::Binary] {
            self.kind(k);
        }

        if self.filter.is_empty() {
            let n = count_text(self.p.doc.tags.len());
            self.rows.push(Row { depth: 0, icon: glyph::TAGS, ink: self.th.ink.plain, text: "All tags".into(), note: n, key: "tags".into(), folder: false, open: false, id: None, what: What::Go(View::Tags) });
        }
    }

    fn kind(&mut self, k: Kind) {
        let mut ids: Vec<(String, u16)> = self.p.doc.chars.values().filter(|c| c.kind == k && !holder(c)).map(|c| (self.labels.get(&c.id).cloned().unwrap_or_else(|| pretty(&self.p.doc, c.id)), c.id)).filter(|(n, id)| self.fits(n) || self.filter == id.to_string()).collect();
        if ids.is_empty() {
            return;
        }

        ids.sort_by_key(|(_, id)| *id);
        let (key, ink) = (format!("{k:?}"), ink_of(&self.th, k));
        let open = self.is_open(&key);
        self.rows.push(Row { depth: 0, icon: icon_of(k), ink, text: plural(k).into(), note: count_text(ids.len()), key, folder: true, open, id: None, what: What::Go(View::All(k)) });
        if !open {
            return;
        }

        for (text, id) in ids {
            let named = self.p.doc.chars[&id].name.is_some() || self.labels.contains_key(&id);
            let note = pick(named, id.to_string(), String::new());
            self.rows.push(Row { depth: 1, icon: icon_of(k), ink, text, note, key: String::new(), folder: false, open: false, id: Some(id), what: What::Go(View::Char(id)) });
        }
    }

    fn scripts(&mut self) {
        let mut root = Folder::default();
        for s in &self.p.scripts.list {
            if !self.fits(&s.path) {
                continue;
            }

            let mut at = &mut root;
            let mut parts: Vec<&str> = s.path.split('/').collect();
            let last = parts.pop().unwrap_or_default();
            for part in parts {
                at = at.folders.entry(part.to_string()).or_default();
            }

            at.files.push((last.to_string(), s.path.clone(), matches!(s.spot, Spot::Class { .. })));
        }

        let n = root.count();
        if n == 0 {
            return;
        }

        let open = self.is_open("scripts");
        self.rows.push(Row { depth: 0, icon: glyph::CODE, ink: self.th.code.kind, text: "Scripts".into(), note: count_text(n), key: "scripts".into(), folder: true, open, id: None, what: What::Folder });
        if open {
            self.folder(&root, "scripts", 1);
        }
    }

    fn folder(&mut self, f: &Folder, base: &str, depth: u8) {
        let mut folders: Vec<_> = f.folders.iter().collect();
        folders.sort_by_cached_key(|(n, _)| order(n));
        for (name, inner) in folders {
            let (mut name, mut inner) = (name.clone(), inner);
            while let (1, true, Some((n, next))) = (inner.folders.len(), inner.files.is_empty(), inner.folders.iter().next()) {
                name = format!("{name}/{n}");
                inner = next;
            }

            let key = format!("{base}/{name}");
            let open = self.is_open(&key);
            let ic = pick(open, glyph::FOLDER_OPEN, glyph::FOLDER);
            self.rows.push(Row { depth, icon: ic, ink: self.th.ink.plain, text: name, note: count_text(inner.count()), key: key.clone(), folder: true, open, id: None, what: What::Folder });
            if open {
                self.folder(inner, &key, depth + 1);
            }
        }

        let mut files: Vec<_> = f.files.iter().collect();
        files.sort_by_cached_key(|f| order(&f.0));
        for (name, path, class) in files {
            let (icon, ink) = (script_icon(name, *class), script_ink(&self.th, name, *class));
            self.rows.push(Row { depth, icon, ink, text: name.clone(), note: String::new(), key: String::new(), folder: false, open: false, id: None, what: What::Go(View::Script(path.clone())) });
        }
    }
}

impl Tree {
    pub fn toggle(&mut self, key: &str) {
        if !self.open.remove(key) {
            self.open.insert(key.to_string());
        }

        self.edits += 1;
    }

    fn reveal(&mut self, p: &Parsed, v: &View) {
        let keys: Vec<String> = match v {
            View::Char(id) => p.doc.chars.get(id).map(|c| format!("{:?}", c.kind)).into_iter().collect(),
            View::Script(path) => {
                let parts: Vec<&str> = path.split('/').collect();
                let mut all = vec!["scripts".to_string()];
                all.extend((1..parts.len()).map(|n| format!("scripts/{}", parts[..n].join("/"))));

                all
            }
            _ => Vec::new(),
        };
        for k in keys {
            self.edits += self.open.insert(k) as u64;
        }
    }

    pub fn open_package(&mut self, path: &str) {
        let parts: Vec<&str> = path.split('/').collect();
        self.filter.clear();
        self.open.insert("scripts".to_string());
        self.open.extend((1..=parts.len()).map(|n| format!("scripts/{}", parts[..n].join("/"))));
        self.edits += 1;
        self.wish = Some(format!("scripts/{path}"));
    }

    pub fn close_all(&mut self) {
        self.open.clear();
        self.edits += 1;
    }
}

pub fn show(ui: &mut Ui, cx: &mut Cx, s: &mut Session) {
    let th = cx.th;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(8.0);
        let w = ui.available_width() - 8.0;
        let r = search(ui, &th, &mut s.tree.filter, "Filter by name or id", w);
        if cx.focus_filter {
            r.request_focus();
        }
    });
    ui.add_space(3.0);
    if std::mem::take(&mut s.tree.follow) && s.tree.filter.is_empty() {
        s.tree.reveal(&s.p, &s.view);
        s.tree.built = None;
        cx.scroll_tree = true;
    }

    let want = (s.stamp, s.tree.edits, s.tree.filter.to_lowercase(), th.dark);
    if s.tree.built.as_ref() != Some(&want) {
        let mut b = Build { th, p: &s.p, labels: &s.labels, filter: want.2.trim().to_string(), open: &s.tree.open, rows: Vec::new() };
        b.all();
        s.tree.rows = Arc::new(b.rows);
        s.tree.built = Some(want);
    }

    let rows = s.tree.rows.clone();
    if rows.is_empty() {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            crate::widgets::label(ui, "No matches", th.faint);
        });
        return;
    }

    let mut area = egui::ScrollArea::vertical().id_salt("tree").auto_shrink([false, false]);
    let wish = s.tree.wish.take();
    let here = match &wish {
        Some(w) => rows.iter().position(|r| r.key == *w),
        None => rows.iter().position(|r| matches!(&r.what, What::Go(v) if *v == s.view)),
    };
    if let Some(i) = here.filter(|_| cx.scroll_tree || wish.is_some()) {
        let h = ui.available_height();
        let top = i as f32 * ROW;
        let now = ui.ctx().data(|d| d.get_temp::<f32>(egui::Id::unique("tree-top"))).unwrap_or(0.0);
        if top < now || top > now + h - ROW * 2.0 {
            area = area.vertical_scroll_offset((top - h / 3.0).max(0.0));
        }
    }

    ui.spacing_mut().item_spacing.y = 0.0;
    let out = area.show_rows(ui, ROW, rows.len(), |ui, range| {
        for i in range {
            row(ui, cx, s, &rows[i]);
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("tree-top"), out.state.clamped_offset().y));
}

const INDENT: f32 = 14.0;
const EDGE: f32 = 6.0;

fn row(ui: &mut Ui, cx: &mut Cx, s: &mut Session, r: &Row) {
    let th = cx.th;
    let active = matches!(&r.what, What::Go(v) if *v == s.view);
    let (rect, resp) = list_row(ui, &th, ROW, Sense::click_and_drag(), active);
    if let Some(id) = r.id.filter(|id| s.p.doc.chars.get(id).is_some_and(|c| drawable(c.kind) && c.kind != Kind::Image)) {
        resp.dnd_set_drag_payload(id);
    }

    for d in 0..r.depth {
        let x = (rect.left() + EDGE + 8.0 + d as f32 * INDENT).round() + 0.5;
        ui.painter().vline(x, rect.y_range(), Stroke::new(1.0, pick(active, th.edge, th.guide)));
    }

    let mut x = rect.left() + EDGE + r.depth as f32 * INDENT;
    let mid = rect.center().y;
    let mut arrow = false;
    if r.folder {
        let at = Rect::from_center_size(pos2(x + 8.0, mid), vec2(18.0, ROW));
        let a = ui.interact(at, resp.id.with("arrow"), Sense::click());
        icon(ui.painter(), pos2(x + 8.0, mid), pick(r.open, glyph::CHEVRON_DOWN, glyph::CHEVRON_RIGHT), pick(a.hovered() || resp.hovered(), th.text, th.faint));
        arrow = a.clicked();
    }

    x += 18.0;
    let thumb = r.id.filter(|id| s.p.doc.chars.get(id).is_some_and(|c| small_pic(c.kind))).and_then(|id| cx.thumbs.get(s.id, &s.p.stage, s.stamp, Some(id)));
    match thumb {
        Some(t) => {
            let size = t.resolution_vec2();
            let k = (17.0 / size.x).min(17.0 / size.y);
            ui.painter().rect_filled(Rect::from_center_size(pos2(x + 8.0, mid), vec2(19.0, 19.0)), 3.0, th.check_b);
            ui.painter().image(t.id(), Rect::from_center_size(pos2(x + 8.0, mid), size * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => icon(ui.painter(), pos2(x + 8.0, mid), r.icon, r.ink),
    }

    x += 23.0;
    let right = rect.right() - 14.0;
    let nw = match r.note.is_empty() {
        true => 0.0,
        false => ui.painter().text(pos2(right, mid), Align2::RIGHT_CENTER, &r.note, FontId::proportional(SMALL), pick(active, th.dim, th.faint)).width() + 8.0,
    };
    clipped(ui, Rect::from_min_max(pos2(x, rect.top()), pos2(right - nw, rect.bottom())), &r.text, FontId::proportional(UI), th.text);
    if let Some(id) = r.id {
        resp.context_menu(|ui| menus::character(ui, cx, s, &[id]));
    }

    if let What::Go(View::Script(path)) = &r.what {
        let class = s.p.doc.as3 && s.script(path).is_some_and(|x| matches!(x.spot, Spot::Class { .. }));
        resp.context_menu(|ui| menus::script(ui, cx, path, class));
    }

    if arrow || (resp.clicked() && matches!(r.what, What::Folder)) {
        s.tree.toggle(&r.key);
        return;
    }

    if let What::Go(v) = &r.what
        && resp.clicked()
    {
        cx.acts.push(Act::Go(v.clone()));
    }
}
