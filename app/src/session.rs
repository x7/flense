use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use egui::Color32;
use flense_core::export::batch::text_of;
use flense_core::font::FontData;
use flense_core::document::{Document, Kind};
use flense_core::render::Stage;
use flense_core::script::index::{Script, Scripts, char_label};
use flense_core::uses::Uses;

use crate::canvas::Canvas;
use crate::code::Code;
use crate::glyph::{self, Glyph};
use crate::grid::Grid;
use crate::paint::is_iface;
use crate::raw::Raw;
use crate::sound::Wave;
use crate::theme::Theme;
use crate::tree::Tree;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum View {
    Stage,
    All(Kind),
    Char(u16),
    Script(String),
    Tags,
}

struct Step {
    label: String,
    doc: Document,
}

#[derive(Clone)]
pub struct Parsed {
    pub doc: Arc<Document>,
    pub stage: Arc<Stage>,
    pub scripts: Arc<Scripts>,
    pub uses: Arc<Uses>,
}

impl Parsed {
    pub fn of(doc: Document) -> Parsed {
        let doc = Arc::new(doc);
        let (scripts, uses) = rayon::join(|| Scripts::of(&doc), || Uses::of(&doc));

        Parsed { stage: Arc::new(Stage::new(doc.clone())), scripts: Arc::new(scripts), uses: Arc::new(uses), doc }
    }
}

pub struct Session {
    pub id: u64,
    pub stamp: u64,
    pub p: Parsed,
    pub view: View,
    back: Vec<View>,
    ahead: Vec<View>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    pub dirty: bool,
    pub picked: BTreeSet<u16>,
    pub tree: Tree,
    pub grid: Grid,
    pub canvas: Canvas,
    pub code: Code,
    pub raw: Raw,
    pub waves: HashMap<u16, Wave>,
    pub sizes: HashMap<u16, usize>,
    pub labels: HashMap<u16, String>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

fn fresh() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn labels(p: &Parsed) -> HashMap<u16, String> {
    let hint = |id: u16, k: Kind| match k {
        Kind::Text | Kind::EditText => text_of(&p.stage, id, false).split_whitespace().collect::<Vec<_>>().join(" "),
        Kind::Font => FontData::load(&p.doc, id).map(|f| f.name).unwrap_or_default(),
        _ => String::new(),
    };

    p.doc.chars.values().filter(|c| c.name.is_none()).map(|c| (c.id, hint(c.id, c.kind))).filter(|(_, t)| !t.trim().is_empty()).map(|(id, t)| (id, t.chars().take(60).collect())).collect()
}

fn sizes(doc: &Document) -> HashMap<u16, usize> {
    doc.chars.values().map(|c| (c.id, doc.tags[c.tag].full().len())).collect()
}

impl Session {
    pub fn new(p: Parsed) -> Session {
        let sizes = sizes(&p.doc);
        let labels = labels(&p);

        Session {
            id: fresh(),
            stamp: fresh(),
            p,
            view: View::Stage,
            back: Vec::new(),
            ahead: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            dirty: false,
            picked: BTreeSet::new(),
            tree: Tree::default(),
            grid: Grid::default(),
            canvas: Canvas::default(),
            code: Code::default(),
            raw: Raw::default(),
            waves: HashMap::new(),
            sizes,
            labels,
        }
    }

    pub fn title(&self) -> String {
        self.p.doc.title()
    }

    pub fn go(&mut self, v: View) {
        if v == self.view {
            return;
        }

        self.back.push(std::mem::replace(&mut self.view, v));
        self.ahead.clear();
        self.landed();
    }

    fn landed(&mut self) {
        self.picked.clear();
        if let View::Char(id) = &self.view {
            self.picked.insert(*id);
        }

        self.canvas.reset();
        self.tree.follow = true;
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_ahead(&self) -> bool {
        !self.ahead.is_empty()
    }

    pub fn go_back(&mut self) {
        if let Some(v) = self.back.pop() {
            self.ahead.push(std::mem::replace(&mut self.view, v));
            self.landed();
        }
    }

    pub fn go_ahead(&mut self) {
        if let Some(v) = self.ahead.pop() {
            self.back.push(std::mem::replace(&mut self.view, v));
            self.landed();
        }
    }

    pub fn script(&self, path: &str) -> Option<&Script> {
        self.p.scripts.list.iter().find(|s| s.path == path)
    }

    pub fn edit<T>(&mut self, label: &str, f: impl FnOnce(&mut Document, &Scripts) -> Result<T>) -> Result<T> {
        let mut next = (*self.p.doc).clone();
        let out = f(&mut next, &self.p.scripts)?;
        self.undo.push(Step { label: label.to_string(), doc: (*self.p.doc).clone() });
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }

        self.redo.clear();
        self.load(next);

        Ok(out)
    }

    fn load(&mut self, mut doc: Document) {
        doc.path = self.p.doc.path.clone();
        self.p = Parsed::of(doc);
        self.sizes = sizes(&self.p.doc);
        self.labels = labels(&self.p);
        self.stamp = fresh();
        self.dirty = true;
        self.waves.clear();
        self.back.retain(|v| alive(&self.p, v));
        self.ahead.retain(|v| alive(&self.p, v));
        self.picked.retain(|id| self.p.doc.chars.contains_key(id));
        if !alive(&self.p, &self.view) {
            self.view = self.back.pop().unwrap_or(View::Stage);
            self.landed();
        }
    }

    pub fn undo_name(&self) -> Option<&str> {
        self.undo.last().map(|s| s.label.as_str())
    }

    pub fn redo_name(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(Step { label: s.label, doc: (*self.p.doc).clone() });
            self.load(s.doc);
        }
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(Step { label: s.label, doc: (*self.p.doc).clone() });
            self.load(s.doc);
        }
    }

    pub fn saved(&mut self, path: PathBuf) {
        let mut doc = (*self.p.doc).clone();
        doc.path = path;
        let doc = Arc::new(doc);
        self.p.stage = Arc::new(Stage::new(doc.clone()));
        self.p.doc = doc;
        self.dirty = false;
    }

    pub fn targets(&self) -> Vec<u16> {
        match &self.view {
            View::Char(id) => vec![*id],
            View::All(_) => self.picked.iter().copied().collect(),
            _ => Vec::new(),
        }
    }

    pub fn name_of(&self, id: u16) -> String {
        self.labels.get(&id).cloned().unwrap_or_else(|| pretty(&self.p.doc, id))
    }
}

fn alive(p: &Parsed, v: &View) -> bool {
    match v {
        View::Char(id) => p.doc.chars.contains_key(id),
        View::Script(path) => p.scripts.list.iter().any(|s| s.path == *path),
        _ => true,
    }
}

pub fn pretty(doc: &Document, id: u16) -> String {
    match doc.chars.get(&id) {
        Some(c) => match (&c.name, doc.as3) {
            (Some(n), true) => n.rsplit('.').next().unwrap_or(n).to_string(),
            (Some(n), false) => n.clone(),
            _ => format!("{} {id}", noun(c.kind)),
        },
        None => format!("Missing {id}"),
    }
}

pub fn file_stem(doc: &Document, id: u16) -> String {
    char_label(doc, id)
}

pub fn noun(k: Kind) -> &'static str {
    match k {
        Kind::Shape => "Shape",
        Kind::Morph => "Morph",
        Kind::Sprite => "Sprite",
        Kind::Button => "Button",
        Kind::Image => "Image",
        Kind::Font => "Font",
        Kind::Text => "Text",
        Kind::EditText => "Text field",
        Kind::Sound => "Sound",
        Kind::Video => "Video",
        Kind::Binary => "Data",
    }
}

pub fn plural(k: Kind) -> &'static str {
    match k {
        Kind::Shape => "Shapes",
        Kind::Morph => "Morph shapes",
        Kind::Sprite => "Sprites",
        Kind::Button => "Buttons",
        Kind::Image => "Images",
        Kind::Font => "Fonts",
        Kind::Text => "Texts",
        Kind::EditText => "Text fields",
        Kind::Sound => "Sounds",
        Kind::Video => "Videos",
        Kind::Binary => "Binary data",
    }
}

pub fn icon_of(k: Kind) -> Glyph {
    match k {
        Kind::Shape => glyph::SHAPE,
        Kind::Morph => glyph::MORPH,
        Kind::Sprite => glyph::SPRITE,
        Kind::Button => glyph::BUTTON,
        Kind::Image => glyph::IMAGE,
        Kind::Font => glyph::FONT,
        Kind::Text => glyph::TEXT,
        Kind::EditText => glyph::FIELD,
        Kind::Sound => glyph::SOUND,
        Kind::Video => glyph::VIDEO,
        Kind::Binary => glyph::BINARY,
    }
}

pub fn ink_of(th: &Theme, k: Kind) -> Color32 {
    match k {
        Kind::Shape | Kind::Morph => th.ink.shape,
        Kind::Sprite | Kind::Video => th.ink.sprite,
        Kind::Button => th.ink.button,
        Kind::Image => th.ink.image,
        Kind::Font | Kind::Text | Kind::EditText => th.ink.text,
        Kind::Sound => th.ink.sound,
        Kind::Binary => th.ink.plain,
    }
}

pub fn script_icon(name: &str, class: bool) -> Glyph {
    match (class, is_iface(name)) {
        (true, true) => glyph::INTERFACE,
        (true, _) => glyph::CLASS,
        _ => glyph::BRACES,
    }
}

pub fn script_ink(th: &Theme, name: &str, class: bool) -> Color32 {
    match (class, is_iface(name)) {
        (true, true) => th.code.iface,
        (true, _) => th.code.kind,
        _ => th.code.word,
    }
}

pub fn read(path: &Path) -> Result<Parsed> {
    Document::open(path).map(Parsed::of)
}
