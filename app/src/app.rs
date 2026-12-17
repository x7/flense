use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use anyhow::Result;
use egui::{Align2, Context, FontId, Key, KeyboardShortcut, Modifiers, Rect, Sense, Stroke, Ui, pos2, vec2};
use flense_core::document::{Document, Kind, RawTag};
use flense_core::edit;
use flense_core::export::batch::{self, Plan, Progress, What};
use flense_core::geom::Mat;
use flense_core::place::{Change, Spot};
use flense_core::cookie::Cookie;
use flense_core::{memory, program, scan};
use flense_core::unscramble::Cleaned;

use crate::cookies::CookieDlg;
use crate::outside::{MemoryDlg, ProgramDlg};
use crate::dialogs::{Dialog, ExportDlg, Header, HeaderDlg, Notice, Order, Tone, notices};
use crate::find::{FindAll, Quick, Scope};
use crate::folder::Folder;
use crate::glyph::{self, Glyph};
use crate::media::FontCache;
use crate::run::{self, Got, Runner};
use crate::session::{Parsed, Session, View};
use crate::settings::Settings;
use crate::sound::Player;
use crate::theme::{CTRL, CURVE, FOOT, HEAD, PAD, ROW, SMALL, TOP, Theme, UI, blend, install_fonts, pick, strong};
use crate::widgets::{branch, clipped, count_text, gap, icon, item, item_on, label, list_row, rule, size_text, small, tool, tool_in, warmth, width_of};
use crate::work::{Painter, Thumbs};
use crate::{canvas, code, grid, inspect, media, raw, tree};

pub enum Act {
    Go(View),
    Back,
    Ahead,
    Reveal(String),
    Open(PathBuf),
    OpenAt(PathBuf, String, usize),
    OpenInner(u16),
    Jump(u64, String, usize),
    PickFiles,
    PickFolder,
    PickScan,
    PickImport,
    Save(bool),
    SaveThenClose(u64),
    SaveAllThenQuit,
    Close(u64),
    CloseNow(u64),
    QuitNow,
    Undo,
    Redo,
    ApplyCode,
    Export(Vec<u16>),
    ExportKind(Kind),
    ExportScripts(Vec<String>),
    ExportFile,
    RunExport(Order),
    Replace(u16),
    AskRemove(Vec<u16>),
    Remove(Vec<u16>),
    AskRename(u16),
    Rename(u16, String),
    AskHeader,
    SetHeader(Header),
    SetText(u16, String),
    DeleteTag(Option<u16>, usize),
    MoveTag(Option<u16>, usize, isize),
    ReplaceTag(Option<u16>, usize, u16),
    SaveBytes(String, Vec<u8>),
    Unused,
    FixNames,
    Unscramble,
    AskClass,
    NewClass(String, bool),
    AskMove(String),
    MoveClass(String, String),
    NewScript,
    FindAll(String),
    Play(u16, f64),
    StopSound,
    ShowFolder(PathBuf),
    MovePlaced(Spot, Mat),
    ChangePlaced(Spot, Mat, Change),
    RemovePlaced(Spot),
    SwapPlaced(Spot, u16),
    Place { owner: Option<u16>, frame: usize, id: u16, at: (f64, f64) },
    PlaceOnStage(u16),
    Duplicate(u16),
    PickNew,
    AddFiles(Vec<PathBuf>),
    NewSprite,
    NewField,
    NewFrame,
    Run,
    GetPlayer,
    PickPlayer,
    SaveCookie(Box<Cookie>),
    AskMemory,
    SearchMemory(u32),
    AskProgram,
    PickProjector,
    SaveProgram(bool),
}

type Then = Box<dyn FnOnce(&mut App, &Context) + Send>;

pub struct Cx<'a> {
    pub th: Theme,
    pub acts: &'a mut Vec<Act>,
    pub thumbs: &'a mut Thumbs,
    pub painter: &'a mut Painter,
    pub player: &'a mut Player,
    pub settings: &'a mut Settings,
    pub fonts: &'a mut FontCache,
    pub open: &'a mut inspect::Open,
    pub text: &'a mut ((u64, u16), String, String),
    pub focus_filter: bool,
    pub focus_find: bool,
    pub scroll_tree: bool,
}

struct Job {
    progress: Arc<Progress>,
    began: Instant,
    out: PathBuf,
}

pub struct App {
    th: Theme,
    settings: Settings,
    tabs: Vec<Session>,
    now: usize,
    thumbs: Thumbs,
    painter: Painter,
    player: Player,
    fonts: FontCache,
    folder: Folder,
    left_files: bool,
    side: f32,
    restyled: bool,
    seen_tab: Option<(u64, u32)>,
    open: inspect::Open,
    text: ((u64, u16), String, String),
    dialog: Option<Dialog>,
    find: FindAll,
    finding: bool,
    quick: Option<Quick>,
    notes: Vec<Notice>,
    tx: Sender<Then>,
    rx: Receiver<Then>,
    loading: usize,
    job: Option<Job>,
    focus_filter: bool,
    focus_find: bool,
    quitting: bool,
    title: String,
    runner: Runner,
    getting: Option<Arc<Got>>,
}

fn blank(name: &str, iface: bool, as3: bool) -> String {
    let (pack, short) = name.rsplit_once('.').unwrap_or(("", name));
    match (as3, iface) {
        (true, true) => format!("package {pack} {{\n    public interface {short} {{\n    }}\n}}\n"),
        (true, false) => format!("package {pack} {{\n    public class {short} {{\n        public function {short}() {{\n            super();\n        }}\n    }}\n}}\n"),
        _ => format!("class {name} {{\n    function {short}() {{\n    }}\n}}\n"),
    }
}

fn key(m: Modifiers, k: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(m, k)
}

impl App {
    pub fn new(cc: &eframe::CreationContext, files: Vec<PathBuf>) -> App {
        let ctx = &cc.egui_ctx;
        let settings = Settings::load();
        let th = pick(settings.light, Theme::light(), Theme::dark());
        install_fonts(ctx);
        th.apply(ctx);
        let (tx, rx) = channel();
        let mut app = App {
            th,
            tabs: Vec::new(),
            now: 0,
            thumbs: Thumbs::new(ctx),
            painter: Painter::new(ctx),
            player: Player::default(),
            fonts: FontCache::new(),
            folder: Folder::default(),
            left_files: false,
            side: 272.0,
            restyled: false,
            seen_tab: None,
            open: Default::default(),
            text: ((0, 0), String::new(), String::new()),
            dialog: None,
            find: FindAll::default(),
            finding: false,
            quick: None,
            notes: Vec::new(),
            tx,
            rx,
            loading: 0,
            job: None,
            focus_filter: false,
            focus_find: false,
            quitting: false,
            title: String::new(),
            runner: Runner::default(),
            getting: None,
            settings,
        };
        if let Some(d) = app.settings.folder.clone().filter(|d| d.is_dir()) {
            app.folder.open(ctx, d);
        }

        for f in files {
            app.take_path(ctx, f);
        }

        app
    }

    fn take_path(&mut self, ctx: &Context, f: PathBuf) {
        let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if f.is_dir() {
            self.use_folder(ctx, f);
            return;
        }

        if !self.tabs.is_empty() && flense_core::add::FILES.contains(&ext.as_str()) {
            self.run(ctx, Act::AddFiles(vec![f]));
            return;
        }

        self.open_file(ctx, f, None);
    }

    fn open_cookie(&mut self, ctx: &Context, path: &Path) {
        match Cookie::open(path) {
            Ok(c) => self.dialog = Some(Dialog::Cookie(CookieDlg::of(c))),
            Err(e) => self.note(ctx, Tone::Bad, format!("Couldn't open {}", path.file_name().unwrap_or_default().to_string_lossy()), e.to_string()),
        }
    }

    fn save_program(&mut self, ctx: &Context, folder: bool) {
        let doc = match self.tabs.get(self.now) {
            Some(s) => s.p.doc.clone(),
            None => return,
        };
        let title = doc.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let source = match folder {
            true => run::player(&self.settings),
            false => self.settings.projector.clone(),
        };
        let source = match source {
            Some(s) => s,
            None => return,
        };
        let ext = source.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let name = format!("{title}{ext}");
        let make = move |to: &Path| -> Result<PathBuf> {
            let movie = doc.to_bytes(doc.header.compression)?;
            if folder {
                let dir = to.join(&title);
                program::folder(&dir, &title, &source, &movie)?;

                return Ok(dir);
            }

            program::write(to, &program::join(&std::fs::read(&source)?, &movie)?)?;

            Ok(to.to_path_buf())
        };
        let (setup, how): (Box<dyn FnOnce(rfd::FileDialog) -> rfd::FileDialog + Send>, How) = match folder {
            true => (Box::new(|d| d), How::Folder),
            false => (Box::new(move |d| d.set_file_name(name)), How::Save),
        };
        self.pick(ctx, setup, how, move |app, ctx, list| match make(&list[0]) {
            Ok(p) => app.note(ctx, Tone::Good, format!("Saved {}", p.file_name().unwrap_or_default().to_string_lossy()), p.parent().unwrap_or(&p).to_string_lossy()),
            Err(e) => app.note(ctx, Tone::Bad, "Couldn't save the program", e.to_string()),
        });
    }

    fn start(&mut self, ctx: &Context) {
        let dirty = self.tabs.get(self.now).is_some_and(|s| s.code.dirty() && matches!(s.view, View::Script(_)));
        if dirty {
            self.run(ctx, Act::ApplyCode);
        }

        let s = match self.tabs.get(self.now).filter(|s| s.code.error.is_none() || !matches!(s.view, View::Script(_))) {
            Some(s) => s,
            None => return,
        };
        let player = match run::player(&self.settings) {
            Some(p) => p,
            None => {
                self.dialog = Some(Dialog::Player);
                return;
            }
        };
        let doc = s.p.doc.clone();
        if let Err(e) = self.runner.start(ctx, &player, &doc) {
            self.note(ctx, Tone::Bad, "Couldn't run the file", format!("{e:#}"));
        }
    }

    fn get_player(&mut self, ctx: &Context) {
        if self.getting.is_some() {
            return;
        }

        let got = Arc::new(Got::default());
        self.getting = Some(got.clone());
        self.later(ctx, move || {
            let made = run::fetch(&got);

            Box::new(move |app, ctx| {
                app.getting = None;
                match made {
                    Ok(_) => app.start(ctx),
                    Err(e) => app.note(ctx, Tone::Bad, "Couldn't get Ruffle", format!("{e:#}")),
                }
            })
        });
    }

    fn use_folder(&mut self, ctx: &Context, d: PathBuf) {
        self.settings.folder = Some(d.clone());
        self.settings.save();
        self.left_files = true;
        self.folder.open(ctx, d);
    }

    pub fn note(&mut self, ctx: &Context, tone: Tone, text: impl Into<String>, detail: impl Into<String>) {
        self.notes.push(Notice { tone, text: text.into(), detail: detail.into(), born: ctx.input(|i| i.time), open: None });
    }

    fn later(&self, ctx: &Context, work: impl FnOnce() -> Then + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    fn open_file(&mut self, ctx: &Context, path: PathBuf, at: Option<(String, usize)>) {
        let path = run::full_path(&path);
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("sol")) {
            return self.open_cookie(ctx, &path);
        }

        if let Some(i) = self.tabs.iter().position(|t| t.p.doc.path == path) {
            self.now = i;
            self.land(at);
            return;
        }

        self.loading += 1;
        self.later(ctx, move || {
            let got = crate::session::read(&path);

            Box::new(move |app, ctx| {
                app.loading -= 1;
                match got {
                    Ok(p) => {
                        app.add(p);
                        app.settings.opened(path);
                        app.land(at);
                    }
                    Err(e) => app.note(ctx, Tone::Bad, format!("Couldn't open {}", path.file_name().unwrap_or_default().to_string_lossy()), e.to_string()),
                }
            })
        });
    }

    fn add(&mut self, p: Parsed) {
        self.tabs.push(Session::new(p));
        self.now = self.tabs.len() - 1;
        self.left_files = false;
    }

    fn land(&mut self, at: Option<(String, usize)>) {
        if let (Some((path, line)), Some(s)) = (at, self.tabs.get_mut(self.now)) {
            s.go(View::Script(path));
            s.code.mode = code::Mode::Source;
            s.code.jump = Some(line);
        }
    }

    fn pick(&self, ctx: &Context, setup: impl FnOnce(rfd::FileDialog) -> rfd::FileDialog + Send + 'static, how: How, then: impl FnOnce(&mut App, &Context, Vec<PathBuf>) + Send + 'static) {
        self.later(ctx, move || {
            let d = setup(rfd::FileDialog::new());
            let got = match how {
                How::Files => d.pick_files(),
                How::File => d.pick_file().map(|f| vec![f]),
                How::Folder => d.pick_folder().map(|f| vec![f]),
                How::Save => d.save_file().map(|f| vec![f]),
            };

            Box::new(move |app, ctx| {
                if let Some(list) = got {
                    then(app, ctx, list);
                }
            })
        });
    }

    fn change(&mut self, ctx: &Context, name: &str, f: impl FnOnce(&mut Document, &flense_core::script::index::Scripts) -> Result<()>) -> bool {
        let done = match self.tabs.get_mut(self.now) {
            Some(s) => s.edit(name, f),
            None => return false,
        };
        if let Err(e) = &done {
            self.note(ctx, Tone::Bad, format!("{name} failed"), e.to_string());
        }

        done.is_ok()
    }

    fn save(&mut self, ctx: &Context, i: usize, ask: bool, after: Option<Then>) {
        let s = match self.tabs.get(i) {
            Some(s) => s,
            None => return,
        };
        let (id, doc) = (s.id, s.p.doc.clone());
        let inner = !doc.path.is_absolute();
        if ask || inner {
            let (dir, name) = (doc.path.parent().map(Path::to_path_buf), doc.title());
            let kinds: &[&str] = match doc.pack {
                Some(_) => &["swc", "swf"],
                None => &["swf"],
            };
            let setup = move |d: rfd::FileDialog| {
                let d = d.set_file_name(name).add_filter("Flash movie", kinds);

                match dir.filter(|x| x.is_dir()) {
                    Some(x) => d.set_directory(x),
                    None => d,
                }
            };
            self.pick(ctx, setup, How::Save, move |app, ctx, list| app.write(ctx, id, &doc, list[0].clone(), after));
            return;
        }

        let path = doc.path.clone();
        self.write(ctx, id, &doc, path, after);
    }

    fn write(&mut self, ctx: &Context, id: u64, doc: &Document, path: PathBuf, after: Option<Then>) {
        match doc.save(&path, doc.header.compression) {
            Ok(()) => {
                if let Some(s) = self.tabs.iter_mut().find(|s| s.id == id) {
                    s.saved(path.clone());
                }

                self.settings.opened(path.clone());
                self.note(ctx, Tone::Good, format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()), path.parent().unwrap_or(&path).to_string_lossy());
                if let Some(f) = after {
                    f(self, ctx);
                }
            }
            Err(e) => self.note(ctx, Tone::Bad, "Couldn't save the file", e.to_string()),
        }
    }

    fn close(&mut self, id: u64) {
        if let Some(i) = self.tabs.iter().position(|s| s.id == id) {
            self.tabs.remove(i);
            self.thumbs.forget(id);
            self.now = match self.now > i {
                true => self.now - 1,
                false => self.now.min(self.tabs.len().saturating_sub(1)),
            };
        }
    }

    fn export(&mut self, ctx: &Context, o: Order) {
        let s = match self.tabs.get(self.now) {
            Some(s) => s,
            None => return,
        };
        let p = s.p.clone();
        let start = self.settings.last_export.clone().filter(|d| d.is_dir()).or_else(|| p.doc.path.parent().map(Path::to_path_buf));
        let setup = move |d: rfd::FileDialog| match start.filter(|x| x.is_dir()) {
            Some(x) => d.set_directory(x),
            None => d,
        };
        self.pick(ctx, setup, How::Folder, move |app, ctx, list| app.run_export(ctx, p, o, list[0].clone()));
    }

    fn run_export(&mut self, ctx: &Context, p: Parsed, o: Order, root: PathBuf) {
        self.settings.last_export = Some(root.clone());
        self.settings.save();
        let stem = Path::new(&p.doc.title()).file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let lone = o.items.iter().all(|i| i.0 == What::Xml);
        let out = match lone || stem.is_empty() {
            true => root,
            false => root.join(stem),
        };
        let progress = Arc::new(Progress::default());
        self.job = Some(Job { progress: progress.clone(), began: Instant::now(), out: out.clone() });
        self.later(ctx, move || {
            let plan = Plan { items: o.items, only: o.only, scripts: o.scripts, zoom: o.zoom, out: out.clone() };
            let pool = rayon::ThreadPoolBuilder::new().stack_size(64 << 20).build();
            match pool {
                Ok(pool) => pool.install(|| batch::run(&p.stage, &p.scripts, &plan, &progress)),
                Err(e) => progress.problems.lock().push(e.to_string()),
            }

            Box::new(move |app, ctx| app.exported(ctx))
        });
    }

    fn exported(&mut self, ctx: &Context) {
        let job = match self.job.take() {
            Some(j) => j,
            None => return,
        };
        let n = job.progress.written.load(Ordering::Relaxed);
        let bad = job.progress.problems.lock().clone();
        let stopped = job.progress.stop.load(Ordering::Relaxed);
        let word = pick(stopped, "Export stopped after", "Exported");
        let text = format!("{word} {} {} in {:.1} s", crate::widgets::count_text(n), pick(n == 1, "file", "files"), job.began.elapsed().as_secs_f32());
        let detail = match bad.len() {
            0 => job.out.to_string_lossy().into_owned(),
            1..=3 => bad.join("\n"),
            k => format!("{}\nand {} more problems", bad[..3].join("\n"), k - 3),
        };
        let tone = pick(bad.is_empty(), Tone::Good, pick(n == 0, Tone::Bad, Tone::Info));
        self.notes.push(Notice { tone, text, detail, born: ctx.input(|i| i.time), open: (n > 0).then_some(job.out) });
    }

    fn run(&mut self, ctx: &Context, act: Act) {
        let act = match self.run_file(ctx, act) {
            Some(a) => a,
            None => return,
        };
        let act = match self.run_dialog(ctx, act) {
            Some(a) => a,
            None => return,
        };
        self.run_edit(ctx, act);
    }

    fn run_file(&mut self, ctx: &Context, act: Act) -> Option<Act> {
        match act {
            Act::Open(p) => self.open_file(ctx, p, None),
            Act::OpenAt(p, path, line) => self.open_file(ctx, p, Some((path, line))),
            Act::Jump(id, path, line) => {
                self.now = self.tabs.iter().position(|s| s.id == id).unwrap_or(self.now);
                self.land(Some((path, line)));
            }
            Act::OpenInner(id) => self.open_inner(ctx, id),
            Act::PickFiles => self.pick(ctx, |d| d.add_filter("Flash files", &["swf", "swc", "sol"]).add_filter("All files", &["*"]), How::Files, |app, ctx, list| list.into_iter().for_each(|f| app.open_file(ctx, f, None))),
            Act::PickFolder => self.pick(ctx, |d| d, How::Folder, |app, ctx, list| app.use_folder(ctx, list[0].clone())),
            Act::PickScan => self.pick(ctx, |d| d, How::File, |app, ctx, list| app.scan(ctx, list[0].clone())),
            Act::PickImport => self.pick(ctx, |d| d, How::Folder, |app, ctx, list| app.import(ctx, &list[0])),
            Act::Save(ask) => self.save(ctx, self.now, ask, None),
            Act::SaveThenClose(id) => {
                let i = self.tabs.iter().position(|s| s.id == id)?;
                self.save(ctx, i, false, Some(Box::new(move |app, _| app.close(id))));
            }
            Act::SaveAllThenQuit => self.save_all(ctx),
            Act::Close(id) => match self.tabs.iter().any(|s| s.id == id && (s.dirty || s.code.dirty())) {
                true => self.dialog = Some(Dialog::Close(id)),
                false => self.close(id),
            },
            Act::CloseNow(id) => self.close(id),
            Act::QuitNow => {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Act::Run => self.start(ctx),
            Act::GetPlayer => self.get_player(ctx),
            Act::PickPlayer => self.pick(ctx, |d| d, How::File, |app, ctx, list| {
                app.settings.player = list.first().cloned();
                app.settings.save();
                app.start(ctx);
            }),
            Act::SaveCookie(c) => {
                let name = c.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.pick(ctx, move |d| d.set_file_name(name).add_filter("Flash save file", &["sol"]), How::Save, move |app, ctx, list| match c.save(&list[0]) {
                    Ok(()) => app.note(ctx, Tone::Good, format!("Saved {}", list[0].file_name().unwrap_or_default().to_string_lossy()), ""),
                    Err(e) => app.note(ctx, Tone::Bad, "Couldn't save the file", e.to_string()),
                });
            }
            Act::AskMemory => self.dialog = Some(Dialog::Memory(MemoryDlg::new())),
            Act::SearchMemory(id) => self.gather(ctx, "in that program".into(), move || memory::search(id)),
            Act::AskProgram => self.dialog = Some(Dialog::Program(ProgramDlg { folder: self.settings.projector.is_none(), ready: run::player(&self.settings).is_some() })),
            Act::PickProjector => self.pick(ctx, |d| d, How::File, |app, _, list| {
                app.settings.projector = list.first().cloned();
                app.settings.save();
            }),
            Act::SaveProgram(folder) => self.save_program(ctx, folder),
            Act::PickNew => self.pick(ctx, |d| d.add_filter("Pictures, sounds and fonts", &flense_core::add::FILES).add_filter("All files", &["*"]), How::Files, |app, ctx, list| app.run(ctx, Act::AddFiles(list))),
            Act::ShowFolder(p) => {
                let opener = match std::env::consts::OS {
                    "macos" => "open",
                    "windows" => "explorer",
                    _ => "xdg-open",
                };
                let _ = std::process::Command::new(opener).arg(p).spawn();
            }
            Act::SaveBytes(name, data) => self.pick(ctx, move |d| d.set_file_name(name), How::Save, move |app, ctx, list| {
                if let Err(e) = std::fs::write(&list[0], &data) {
                    app.note(ctx, Tone::Bad, "Couldn't save the bytes", e.to_string());
                }
            }),
            other => return Some(other),
        }

        None
    }

    fn save_all(&mut self, ctx: &Context) {
        let next = self.tabs.iter().position(|s| s.dirty);
        match next {
            Some(i) => self.save(ctx, i, false, Some(Box::new(|app, ctx| app.save_all(ctx)))),
            None => self.run(ctx, Act::QuitNow),
        }
    }

    fn run_dialog(&mut self, ctx: &Context, act: Act) -> Option<Act> {
        if let Act::RunExport(o) = act {
            self.export(ctx, o);
            return None;
        }

        if let Act::StopSound = act {
            self.player.stop();
            return None;
        }

        let s = self.tabs.get_mut(self.now)?;
        match act {
            Act::Go(v) => s.go(v),
            Act::Back => s.go_back(),
            Act::Ahead => s.go_ahead(),
            Act::Reveal(p) => {
                s.tree.open_package(&p);
                self.left_files = false;
            }
            Act::Undo => s.undo(),
            Act::Redo => s.redo(),
            Act::ApplyCode => code::apply(s),
            Act::Export(ids) => self.dialog = Some(Dialog::Export(ExportDlg::chars(s, ids))),
            Act::ExportKind(k) => self.dialog = Some(Dialog::Export(ExportDlg::kind(s, k))),
            Act::ExportScripts(p) => self.dialog = Some(Dialog::Export(ExportDlg::scripts(s, &p))),
            Act::ExportFile => self.dialog = Some(Dialog::Export(ExportDlg::whole(s))),
            Act::AskHeader => self.dialog = Some(Dialog::Header(HeaderDlg::of(s))),
            Act::AskRename(id) => self.dialog = Some(Dialog::Rename(id, s.p.doc.names.get(&id).cloned().unwrap_or_default())),
            Act::AskClass => self.dialog = Some(Dialog::Class(String::new(), false)),
            Act::AskMove(p) => {
                let name = p.replace('/', ".");
                self.dialog = Some(Dialog::Move(p, name));
            }
            Act::AskRemove(ids) => {
                let extra = s.p.uses.only_for(&s.p.doc, &ids).into_iter().filter(|i| !ids.contains(i)).collect();
                self.dialog = Some(Dialog::Remove { ids, extra, with: true });
            }
            Act::FindAll(q) => {
                self.find.query = q;
                self.find.scope = Scope::File;
                self.find.focus = true;
                self.finding = true;
            }
            Act::Play(id, from) => {
                let pcm = media::wave(s, id).map(|w| w.pcm.clone())?;
                let key = (s.id, Some(id));
                if let Err(e) = self.player.play(key, &pcm, from) {
                    self.note(ctx, Tone::Bad, "Couldn't play the sound", e.to_string());
                }
            }
            other => return Some(other),
        }

        None
    }

    fn run_place(&mut self, ctx: &Context, act: Act) -> Option<Act> {
        match act {
            Act::MovePlaced(spot, by) => {
                self.change(ctx, "Move", |d, _| d.move_placed(&spot, &by));
            }
            Act::ChangePlaced(spot, now, c) => {
                self.change(ctx, "Change item", |d, _| d.change_placed(&spot, &now, &c));
            }
            Act::RemovePlaced(spot) => {
                self.change(ctx, "Take off the stage", |d, _| d.remove_placed(&spot));
            }
            Act::SwapPlaced(spot, other) => {
                let done = self.change(ctx, "Reorder", |d, _| d.swap_depths(spot.owner, spot.depth, other));
                if let Some(s) = self.tabs.get_mut(self.now).filter(|_| done) {
                    s.canvas.chosen = Some(other);
                }
            }
            Act::PlaceOnStage(id) => {
                let s = self.tabs.get_mut(self.now)?;
                s.go(View::Stage);
                let b = canvas::stage_bounds(s, None);
                self.place(ctx, None, 0, id, ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0));
            }
            Act::Place { owner, frame, id, at } => self.place(ctx, owner, frame, id, at),
            Act::Duplicate(id) => self.add_new(ctx, "Duplicate", |d| d.copy_char(id)),
            Act::AddFiles(list) => self.add_new(ctx, "Add files", |d| {
                let mut last = 0;
                for f in &list {
                    last = d.add_file(f).map_err(|e| anyhow::anyhow!("{}: {e}", f.file_name().unwrap_or_default().to_string_lossy()))?;
                }

                Ok(last)
            }),
            Act::NewSprite => self.add_new(ctx, "New sprite", |d| d.add_sprite()),
            Act::NewField => self.add_new(ctx, "New text field", |d| d.add_field("Text")),
            Act::NewFrame => {
                let (owner, frame) = self.tabs.get(self.now).map(|s| (s.canvas.owner, s.canvas.frame))?;
                self.change(ctx, "New frame", |d, _| d.insert_frame(owner, frame));
            }
            other => return Some(other),
        }

        None
    }

    fn place(&mut self, ctx: &Context, owner: Option<u16>, frame: usize, id: u16, (x, y): (f64, f64)) {
        let b = match self.tabs.get(self.now) {
            Some(s) => s.p.stage.char_bounds(id, 0),
            None => return,
        };
        let mid = match b.is_empty() {
            true => (0.0, 0.0),
            false => ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0),
        };
        let mut put = None;
        self.change(ctx, "Place", |d, _| {
            put = Some(d.add_placed(owner, frame, id, &Mat::shift(x - mid.0, y - mid.1))?);

            Ok(())
        });
        if let (Some(s), Some(p)) = (self.tabs.get_mut(self.now), put) {
            s.canvas.chosen = Some(p.depth);
        }
    }

    fn add_new(&mut self, ctx: &Context, name: &str, f: impl FnOnce(&mut Document) -> Result<u16>) {
        let mut made = None;
        self.change(ctx, name, |d, _| {
            made = Some(f(d)?);

            Ok(())
        });
        if let (Some(s), Some(id)) = (self.tabs.get_mut(self.now), made) {
            s.go(View::Char(id));
        }
    }

    fn new_script(&mut self, ctx: &Context, name: &str, f: impl FnOnce(&mut Document, &flense_core::script::index::Scripts) -> Result<String>) {
        let mut made = None;
        self.change(ctx, name, |d, s| {
            made = Some(f(d, s)?);

            Ok(())
        });
        if let (Some(s), Some(p)) = (self.tabs.get_mut(self.now), made) {
            s.go(View::Script(p));
        }
    }

    fn told_clean(&mut self, ctx: &Context, got: Cleaned) {
        let left = match got.skipped {
            0 => String::new(),
            n => format!("{n} couldn't be read and were left as they are"),
        };
        let text = match got.changed {
            0 => "No scrambled code found".to_string(),
            1 => "Cleaned up 1 script".to_string(),
            n => format!("Cleaned up {n} scripts"),
        };
        self.note(ctx, Tone::Info, text, left);
    }

    fn run_edit(&mut self, ctx: &Context, act: Act) {
        let act = match self.run_place(ctx, act) {
            Some(a) => a,
            None => return,
        };
        match act {
            Act::Remove(ids) => {
                let set = ids.iter().copied().collect();
                if self.change(ctx, "Remove", |d, _| d.remove_chars(&set)) {
                    let n = ids.len();
                    self.note(ctx, Tone::Info, format!("Removed {n} {}", pick(n == 1, "item", "items")), "Ctrl+Z brings them back");
                }
            }
            Act::Rename(id, name) => {
                self.change(ctx, "Rename", |d, _| d.set_name(id, &name));
            }
            Act::SetText(id, text) => {
                self.change(ctx, "Edit text", |d, _| edit::replace_with(d, id, text.as_bytes(), "txt"));
            }
            Act::SetHeader(h) => {
                self.change(ctx, "Edit properties", |d, _| {
                    d.header.version = h.version;
                    d.header.frame_rate = swf::Fixed8::from_f32(h.fps);
                    d.header.compression = h.compression;
                    let r = &mut d.header.stage_size;
                    r.x_max = r.x_min + swf::Twips::from_pixels(h.size[0]);
                    r.y_max = r.y_min + swf::Twips::from_pixels(h.size[1]);

                    d.set_background(swf::Color { r: h.color[0], g: h.color[1], b: h.color[2], a: 255 })
                });
            }
            Act::DeleteTag(owner, at) => {
                self.change(ctx, "Delete tag", |d, _| d.put_tag(owner, at, None));
            }
            Act::MoveTag(owner, at, by) => {
                let to = at.saturating_add_signed(by);
                let moved = self.change(ctx, "Move tag", |d, _| d.move_tag(owner, at, to));
                if let Some(s) = self.tabs.get_mut(self.now).filter(|_| moved) {
                    s.raw.chosen = Some((owner, to));
                }
            }
            Act::ReplaceTag(owner, at, code) => self.pick(ctx, |d| d, How::File, move |app, ctx, list| {
                app.change(ctx, "Replace tag bytes", |d, _| {
                    let data = std::fs::read(&list[0])?;

                    d.put_tag(owner, at, Some(RawTag::new(code, &data)))
                });
            }),
            Act::Replace(id) => self.ask_replace(ctx, id),
            Act::Unused => {
                let mut n = 0;
                let done = self.change(ctx, "Remove unused items", |d, _| {
                    n = d.remove_unused()?;

                    Ok(())
                });
                if done {
                    self.note(ctx, Tone::Info, format!("Removed {n} unused items"), "Items that scripts attach by export name are kept");
                }
            }
            Act::Unscramble => {
                let mut got = Default::default();
                let done = self.change(ctx, "Clean up scrambled code", |d, s| {
                    got = d.unscramble(s)?;

                    Ok(())
                });
                if done {
                    self.told_clean(ctx, got);
                }
            }
            Act::NewClass(name, iface) => self.new_script(ctx, "New class", |d, s| d.add_class(s, &blank(&name, iface, d.as3))),
            Act::MoveClass(from, to) => self.new_script(ctx, "Rename class", |d, s| {
                d.rename_class(s, &from.replace('/', "."), &to)?;

                Ok(to.replace('.', "/"))
            }),
            Act::NewScript => {
                let (owner, frame) = match self.tabs.get(self.now) {
                    Some(s) => (s.canvas.owner, s.canvas.frame),
                    None => return,
                };
                self.new_script(ctx, "New frame script", |d, _| d.add_action(owner, frame));
            }
            Act::FixNames => {
                let mut n = 0;
                let done = self.change(ctx, "Rename unreadable names", |d, s| {
                    n = d.fix_names(s)?;

                    Ok(())
                });
                if done {
                    self.note(ctx, Tone::Info, format!("Renamed {n} unreadable names"), "");
                }
            }
            _ => {}
        }
    }

    fn ask_replace(&mut self, ctx: &Context, id: u16) {
        let kind = match self.tabs.get(self.now).and_then(|s| s.p.doc.chars.get(&id)) {
            Some(c) => c.kind,
            None => return,
        };
        let setup = move |d: rfd::FileDialog| d.add_filter("Supported files", edit::replaceable(kind));
        self.pick(ctx, setup, How::File, move |app, ctx, list| {
            app.change(ctx, "Replace", |d, _| edit::replace(d, id, &list[0]));
        });
    }

    fn open_inner(&mut self, ctx: &Context, id: u16) {
        let s = match self.tabs.get(self.now) {
            Some(s) => s,
            None => return,
        };
        let data = s.p.doc.char_tag(id).map(|t| t.body().get(6..).unwrap_or(&[]).to_vec()).unwrap_or_default();
        let name = PathBuf::from(format!("{}.swf", s.name_of(id)));
        match Document::from_bytes(&name, &data) {
            Ok(d) => self.add(Parsed::of(d)),
            Err(e) => self.note(ctx, Tone::Bad, "That data is not a SWF", e.to_string()),
        }
    }

    fn scan(&mut self, ctx: &Context, path: PathBuf) {
        self.gather(ctx, path.to_string_lossy().into_owned(), move || scan::file(&path));
    }

    fn gather(&mut self, ctx: &Context, place: String, find: impl FnOnce() -> Result<Vec<scan::Found>> + Send + 'static) {
        self.loading += 1;
        self.later(ctx, move || {
            let got = find();

            Box::new(move |app, ctx| {
                app.loading -= 1;
                let list = match got {
                    Ok(l) => l,
                    Err(e) => return app.note(ctx, Tone::Bad, "Couldn't look for SWFs", e.to_string()),
                };
                let n = list.len();
                for f in list.into_iter().take(30) {
                    let name = PathBuf::from(f.name.rsplit('/').next().unwrap_or("found.swf"));
                    if let Ok(d) = Document::from_bytes(&name, &f.data) {
                        app.add(Parsed::of(d));
                    }
                }

                app.note(ctx, pick(n > 0, Tone::Good, Tone::Info), format!("Found {n} {}", pick(n == 1, "SWF", "SWFs")), place);
            })
        });
    }

    fn import(&mut self, ctx: &Context, dir: &Path) {
        let mut got = None;
        let done = self.change(ctx, "Import folder", |d, s| {
            got = Some(edit::import_folder(d, s, dir)?);

            Ok(())
        });
        if let Some(b) = got.filter(|_| done) {
            let detail = b.problems.iter().take(3).cloned().collect::<Vec<_>>().join("\n");
            self.note(ctx, pick(b.problems.is_empty(), Tone::Good, Tone::Info), format!("Imported {} files", b.done), detail);
        }
    }

    fn shortcuts(&mut self, ctx: &Context, acts: &mut Vec<Act>) {
        let hit = |k: KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(&k));
        let cmd = Modifiers::COMMAND;
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        if hit(key(both, Key::F)) {
            self.finding = true;
            self.find.focus = true;
        }

        if hit(key(both, Key::S)) {
            acts.push(Act::Save(true));
        }

        if hit(key(cmd, Key::S)) {
            acts.push(Act::Save(false));
        }

        if hit(key(cmd, Key::O)) {
            acts.push(Act::PickFiles);
        }

        if hit(key(cmd, Key::E)) && !self.tabs.is_empty() {
            acts.push(Act::ExportFile);
        }

        if hit(key(cmd, Key::P)) && !self.tabs.is_empty() {
            self.quick = Some(Quick::default());
        }

        if hit(key(Modifiers::NONE, Key::F5)) && !self.tabs.is_empty() {
            acts.push(Act::Run);
        }

        if hit(key(cmd, Key::W)) {
            acts.extend(self.tabs.get(self.now).map(|s| Act::Close(s.id)));
        }

        if hit(key(Modifiers::ALT, Key::ArrowLeft)) {
            acts.push(Act::Back);
        }

        if hit(key(Modifiers::ALT, Key::ArrowRight)) {
            acts.push(Act::Ahead);
        }

        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }

        let ids = self.tabs.get(self.now).map(|s| s.targets()).unwrap_or_default();
        if self.dialog.is_none() && !ids.is_empty() && hit(key(Modifiers::NONE, Key::Delete)) {
            acts.push(Act::AskRemove(ids));
        }

        if hit(key(both, Key::Z)) || hit(key(cmd, Key::Y)) {
            acts.push(Act::Redo);
        }

        if hit(key(cmd, Key::Z)) {
            acts.push(Act::Undo);
        }

        if hit(key(Modifiers::NONE, Key::Slash)) {
            self.focus_filter = true;
        }

        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1)) {
            acts.push(Act::Back);
        }

        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra2)) {
            acts.push(Act::Ahead);
        }
    }

    fn menus(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let has = !self.tabs.is_empty();
        let recent = self.settings.recent.clone();
        let (undo, redo) = self.tabs.get(self.now).map(|s| (s.undo_name().map(String::from), s.redo_name().map(String::from))).unwrap_or_default();
        let lit = self.th.pressed;
        let bar = egui::Id::unique("menu-bar");
        let was = ui.ctx().data(|d| d.get_temp::<bool>(bar)).unwrap_or(false);
        let mut any = false;
        let mut menu = |ui: &mut Ui, name: &str, f: &mut dyn FnMut(&mut Ui)| {
            let back = ui.painter().add(egui::Shape::Noop);
            let r = ui.menu_button(name, |ui| {
                ui.set_width(262.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                f(ui);
            }).response;
            let id = egui::Popup::default_response_id(&r);
            if was && r.hovered() && !egui::Popup::is_id_open(ui.ctx(), id) {
                egui::Popup::open_id(ui.ctx(), id);
            }

            let open = egui::Popup::is_id_open(ui.ctx(), id);
            any |= open;
            if open {
                ui.painter().set(back, egui::Shape::rect_filled(r.rect, CURVE, lit));
            }
        };
        ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
        let w = &mut ui.visuals_mut().widgets;
        for w in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            w.bg_stroke = Stroke::NONE;
        }

        ui.spacing_mut().item_spacing.x = 0.0;
        menu(ui, "File", &mut |ui| {
            let list = [("Open...", "Ctrl+O", true, 0), ("Open folder...", "", true, 1), ("Find SWFs inside a file...", "", true, 2)];
            for (text, keys, on, n) in list {
                if item_on(ui, text, keys, on) {
                    acts.push([Act::PickFiles, Act::PickFolder, Act::PickScan].into_iter().nth(n).unwrap_or(Act::PickFiles));
                }
            }

            if item(ui, "Find SWFs in a running program...", "") {
                acts.push(Act::AskMemory);
            }

            branch(ui, "Open recent", |ui| {
                ui.set_width(280.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                for p in recent.iter().take(14) {
                    if item(ui, &p.file_name().unwrap_or_default().to_string_lossy(), "") {
                        acts.push(Act::Open(p.clone()));
                    }
                }
            });
            gap(ui);
            if item_on(ui, "Save", "Ctrl+S", has) {
                acts.push(Act::Save(false));
            }

            if item_on(ui, "Save as...", "Ctrl+Shift+S", has) {
                acts.push(Act::Save(true));
            }

            if item_on(ui, "Save as a program...", "", has) {
                acts.push(Act::AskProgram);
            }

            gap(ui);
            if item_on(ui, "Export...", "Ctrl+E", has) {
                acts.push(Act::ExportFile);
            }

            if item_on(ui, "Import edited files...", "", has) {
                acts.push(Act::PickImport);
            }
        });
        menu(ui, "Edit", &mut |ui| {
            let name = |t: &str, n: &Option<String>| n.as_ref().map(|n| format!("{t} {}", n.to_lowercase())).unwrap_or_else(|| t.to_string());
            if item_on(ui, &name("Undo", &undo), "Ctrl+Z", undo.is_some()) {
                acts.push(Act::Undo);
            }

            if item_on(ui, &name("Redo", &redo), "Ctrl+Shift+Z", redo.is_some()) {
                acts.push(Act::Redo);
            }

            gap(ui);
            if item_on(ui, "Go to...", "Ctrl+P", has) {
                self.quick = Some(Quick::default());
            }

            if item_on(ui, "Find in all scripts...", "Ctrl+Shift+F", has) {
                self.finding = true;
                self.find.focus = true;
            }
        });
        menu(ui, "Insert", &mut |ui| {
            if item_on(ui, "Pictures, sounds or fonts...", "", has) {
                acts.push(Act::PickNew);
            }

            if item_on(ui, "New sprite", "", has) {
                acts.push(Act::NewSprite);
            }

            if item_on(ui, "New text field", "", has) {
                acts.push(Act::NewField);
            }

            gap(ui);
            let old = self.tabs.get(self.now).is_some_and(|s| !s.p.doc.as3);
            if item_on(ui, "New class...", "", has) {
                acts.push(Act::AskClass);
            }

            let timed = self.tabs.get(self.now).is_some_and(|s| matches!(s.view, View::Stage | View::Char(_)) && canvas::timed(s, s.canvas.owner));
            if item_on(ui, "New frame after this one", "", timed) {
                acts.push(Act::NewFrame);
            }

            if item_on(ui, "New script on this frame", "", timed && old) {
                acts.push(Act::NewScript);
            }
        });
        menu(ui, "Tools", &mut |ui| {
            if item_on(ui, "Run", "F5", has) {
                acts.push(Act::Run);
            }

            if item(ui, "Choose the Flash player...", "") {
                acts.push(Act::PickPlayer);
            }

            gap(ui);
            if item_on(ui, "File properties...", "", has) {
                acts.push(Act::AskHeader);
            }

            if item_on(ui, "Remove unused items", "", has) {
                acts.push(Act::Unused);
            }

            if item_on(ui, "Rename unreadable names", "", has) {
                acts.push(Act::FixNames);
            }

            if item_on(ui, "Clean up scrambled code", "", has) {
                acts.push(Act::Unscramble);
            }
        });
        menu(ui, "View", &mut |ui| {
            if item(ui, pick(self.settings.light, "Dark theme", "Light theme"), "") {
                self.settings.light = !self.settings.light;
                self.settings.save();
                self.th = pick(self.settings.light, Theme::light(), Theme::dark());
                self.th.apply(ui.ctx());
                self.restyled = true;
            }

            if item(ui, pick(self.runner.shown, "Hide output", "Show output"), "") {
                self.runner.shown = !self.runner.shown;
            }

            if item_on(ui, "Collapse the list", "", has) {
                self.tabs.iter_mut().for_each(|s| s.tree.close_all());
            }
        });
        ui.ctx().data_mut(|d| d.insert_temp(bar, any));
    }

    fn top(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let th = self.th;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, th.bar);
        rule(ui, &th, full);
        ui.horizontal_centered(|ui| {
            ui.add_space(6.0);
            self.menus(ui, acts);
            if self.tabs.is_empty() {
                return;
            }

            let from = (full.left() + self.side).max(ui.cursor().left() + 8.0);
            ui.add_space(from - ui.cursor().left());
            ui.spacing_mut().item_spacing.x = 0.0;
            let tools = CTRL * 4.0 + 6.0 * 3.0 + 14.0;
            let room = (ui.available_width() - tools - 8.0).max(120.0);
            self.strip(ui, room, acts);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(4.0);
                self.actions(ui, acts);
            });
        });
    }

    fn actions(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let th = self.th;
        if tool(ui, &th, glyph::DOWNLOAD, "Export (Ctrl+E)", self.job.is_none(), false).clicked() {
            acts.push(Act::ExportFile);
        }

        if tool(ui, &th, glyph::SAVE, "Save (Ctrl+S)", self.tabs[self.now].dirty, false).clicked() {
            acts.push(Act::Save(false));
        }

        if tool(ui, &th, glyph::SEARCH, "Go to anything (Ctrl+P)", true, false).clicked() {
            self.quick = Some(Quick::default());
        }

        if tool_in(ui, &th, glyph::PLAY, "Run (F5)", self.getting.is_none(), false, th.green).clicked() {
            acts.push(Act::Run);
        }
    }

    fn strip(&mut self, ui: &mut Ui, room: f32, acts: &mut Vec<Act>) {
        let need: f32 = (0..self.tabs.len()).map(|i| self.tab_width(ui, i)).sum();
        let more = need > room;
        let wide = room - pick(more, CTRL + 4.0, 0.0);
        ui.allocate_ui(vec2(wide, TOP), |ui| {
            ui.set_min_size(vec2(wide, TOP));
            egui::ScrollArea::horizontal().id_salt("tabs").auto_shrink([false, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.spacing_mut().interact_size.y = TOP;
                ui.horizontal(|ui| {
                    for i in 0..self.tabs.len() {
                        self.tab(ui, i, acts);
                    }
                });
            });
        });
        if more {
            ui.add_space(4.0);
            self.all_tabs(ui);
        }
    }

    fn all_tabs(&mut self, ui: &mut Ui) {
        let r = tool(ui, &self.th, glyph::CHEVRON_DOWN, "All open files", true, false);
        egui::Popup::menu(&r).show(|ui| {
            ui.set_width(260.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in 0..self.tabs.len() {
                let s = &self.tabs[i];
                if item(ui, &s.title(), pick(s.dirty, "unsaved", "")) {
                    self.now = i;
                }
            }
        });
    }

    fn tab_width(&self, ui: &Ui, i: usize) -> f32 {
        (width_of(ui, &self.tabs[i].title(), FontId::proportional(UI)) + 66.0).round().clamp(112.0, 240.0)
    }

    fn tab(&mut self, ui: &mut Ui, i: usize, acts: &mut Vec<Act>) {
        let th = self.th;
        let w = self.tab_width(ui, i);
        let s = &self.tabs[i];
        let on = i == self.now;
        let (rect, r) = ui.allocate_exact_size(vec2(w, TOP), Sense::click());
        let place = (s.id, ui.clip_rect().width() as u32);
        if on && self.seen_tab != Some(place) {
            ui.scroll_to_rect(rect, None);
            self.seen_tab = Some(place);
        }

        let inner = rect.with_max_y(rect.bottom() - 1.0);
        let warm = warmth(ui, r.id.with("warm"), r.hovered());
        match on {
            true => {
                ui.painter().rect_filled(rect, 0.0, th.editor);
                ui.painter().rect_filled(rect.with_max_y(rect.top() + 2.0), 0.0, th.head);
            }
            false => {
                ui.painter().rect_filled(inner, 0.0, th.hover.gamma_multiply(warm));
            }
        }

        let quiet = on || i + 1 == self.now || i + 1 == self.tabs.len();
        if !quiet && warm < 0.5 {
            ui.painter().vline(rect.right() - 0.5, rect.top() + 11.0..=rect.bottom() - 11.0, Stroke::new(1.0, th.edge));
        }

        let mid = rect.center().y;
        icon(ui.painter(), pos2(rect.left() + 18.0, mid), glyph::MOVIE, pick(on, th.head, blend(th.faint, th.dim, warm)));
        let name = s.title();
        clipped(ui, Rect::from_min_max(pos2(rect.left() + 31.0, rect.top()), pos2(rect.right() - 32.0, rect.bottom())), &name, FontId::proportional(UI), pick(on, th.text, blend(th.dim, th.text, warm)));
        let at = Rect::from_center_size(pos2(rect.right() - 17.0, mid), vec2(18.0, 18.0));
        let x = ui.interact(at, r.id.with("x"), Sense::click());
        let near = x.hovered() || r.hovered();
        if x.hovered() {
            ui.painter().rect_filled(at, 3.0, pick(x.is_pointer_button_down_on(), th.edge, th.pressed));
        }

        if s.dirty && !near {
            ui.painter().circle_filled(at.center(), 3.5, th.dim);
        }

        if near || (on && !s.dirty) {
            icon(ui.painter(), at.center(), glyph::X, pick(x.hovered(), th.text, th.faint));
        }

        if x.clicked() || r.middle_clicked() {
            acts.push(Act::Close(s.id));
            return;
        }

        let tip = s.p.doc.path.to_string_lossy().into_owned();
        if r.on_hover_text(tip).clicked() {
            self.now = i;
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let th = self.th;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, th.bar);
        ui.painter().hline(full.x_range(), full.top() + 0.5, Stroke::new(1.0, th.line));
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.add_space(PAD);
            if let Some(s) = self.tabs.get(self.now) {
                let d = &s.p.doc;
                small(ui, format!("{} symbols", count_text(d.chars.len())), th.faint);
                small(ui, format!("{} scripts", count_text(s.p.scripts.list.len())), th.faint);
                if !s.p.scripts.broken.is_empty() {
                    small(ui, "Some bytecode could not be read", th.red).on_hover_text(s.p.scripts.broken.join("\n"));
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(PAD);
                self.about(ui);
                if self.loading > 0 {
                    small(ui, "Opening...", th.dim);
                    ui.add(egui::Spinner::new().size(12.0));
                }

                if let Some(g) = &self.getting {
                    let (done, total) = (g.done.load(Ordering::Relaxed), g.total.load(Ordering::Relaxed));
                    small(ui, format!("Getting Ruffle, {} of {}", size_text(done as usize), size_text(total as usize)), th.dim);
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }

                if let Some(j) = &self.job {
                    let (done, total) = (j.progress.done.load(Ordering::Relaxed), j.progress.total.load(Ordering::Relaxed).max(1));
                    let stop = ui.add(egui::Label::new(egui::RichText::new("Cancel").size(SMALL).color(th.accent)).sense(Sense::click()));
                    if stop.clicked() {
                        j.progress.stop.store(true, Ordering::Relaxed);
                    }

                    let (rect, _) = ui.allocate_exact_size(vec2(140.0, 4.0), Sense::hover());
                    ui.painter().rect_filled(rect, 2.0, th.pressed);
                    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(140.0 * done as f32 / total as f32, 4.0)), 2.0, th.accent);
                    small(ui, format!("Exporting {done} of {total}"), th.dim);
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
                }
            });
        });
    }

    fn about(&self, ui: &mut Ui) {
        let th = self.th;
        let s = match self.tabs.get(self.now) {
            Some(s) => s,
            None => return,
        };
        let d = &s.p.doc;
        small(ui, size_text(d.raw_len), th.faint).on_hover_text("Size when unpacked");
        small(ui, pick(d.as3, "ActionScript 3", "ActionScript 2"), th.dim);
        small(ui, format!("Flash {}", d.version()), th.faint);
        if !matches!(s.view, View::Script(_)) {
            return;
        }

        let text = match s.code.spot {
            Some((row, col, 0)) => format!("{}:{}", row + 1, col + 1),
            Some((row, col, n)) => format!("{}:{} ({} selected)", row + 1, col + 1, count_text(n)),
            None => return,
        };
        small(ui, text, th.dim).on_hover_text("Line and column");
    }

    fn welcome(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let th = self.th;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, th.editor);
        let w = (full.width() - 80.0).min(820.0);
        let area = Rect::from_min_max(pos2((full.center().x - w / 2.0).round(), (full.top() + (full.height() * 0.16).min(130.0)).round()), pos2(full.center().x + w / 2.0, full.bottom() - 12.0));
        let start = area.with_max_x(area.left() + 300.0);
        let rest = area.with_min_x(start.right() + 48.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(start), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(egui::RichText::new("Flense").font(strong(24.0)).color(th.text));
            ui.add_space(4.0);
            label(ui, "Open a SWF to look inside it,", th.dim);
            label(ui, "or drop files and folders here.", th.dim);
            ui.add_space(22.0);
            let list = [(glyph::MOVIE, "Open SWF...", "Ctrl+O", Act::PickFiles), (glyph::FOLDER_OPEN, "Open folder...", "", Act::PickFolder), (glyph::SCAN, "Find SWFs inside a file...", "", Act::PickScan), (glyph::BINARY, "Find SWFs in a running program...", "", Act::AskMemory)];
            for (ic, text, keys, act) in list {
                if start_row(ui, &th, ic, text, keys) {
                    acts.push(act);
                }
            }
        });
        let recent: Vec<PathBuf> = self.settings.recent.iter().filter(|p| p.is_file()).cloned().collect();
        if recent.is_empty() {
            return;
        }

        ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(9.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Recent").font(strong(UI)).color(th.dim));
            });
            ui.add_space(8.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for p in &recent {
                    recent_row(ui, &th, p, acts);
                }
            });
        });
    }

    fn left(&mut self, ui: &mut Ui, cx_acts: &mut Vec<Act>) {
        let th = self.th;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEAD), Sense::hover());
        rule(ui, &th, rect);
        let mut x = rect.left() + PAD;
        let files = self.left_files || self.tabs.is_empty();
        for (name, kind) in [("Library", false), ("Folder", true)] {
            let on = files == kind;
            let font = strong(UI);
            let w = width_of(ui, name, font.clone()).round();
            let at = Rect::from_min_size(pos2(x, rect.top()), vec2(w, HEAD));
            let r = ui.interact(at.expand2(vec2(8.0, 0.0)), ui.scope_id().with(name), Sense::click());
            let warm = warmth(ui, r.id, r.hovered() || on);
            ui.painter().text(at.center(), Align2::CENTER_CENTER, name, font, blend(th.faint, th.text, warm));
            let k = warmth(ui, r.id.with("on"), on);
            ui.painter().rect_filled(Rect::from_min_max(pos2(at.left(), at.bottom() - 2.0), at.max), 0.0, th.dim.gamma_multiply(k));
            if r.clicked() {
                self.left_files = kind;
            }

            x += w + 18.0;
        }

        let spot = Rect::from_min_max(pos2(rect.right() - CTRL - 8.0, rect.top()), pos2(rect.right() - 8.0, rect.bottom()));
        let mut side = ui.new_child(egui::UiBuilder::new().max_rect(spot).layout(egui::Layout::right_to_left(egui::Align::Center)));
        if !files && tool(&mut side, &th, glyph::COLLAPSE, "Collapse the list", true, false).clicked() {
            self.tabs[self.now].tree.close_all();
        }

        let files = self.left_files || self.tabs.is_empty();
        let App { folder, tabs, now, .. } = self;
        if files {
            let path = tabs.get(*now).map(|s| s.p.doc.path.clone());
            let mut cx = Cx { th, acts: cx_acts, thumbs: &mut self.thumbs, painter: &mut self.painter, player: &mut self.player, settings: &mut self.settings, fonts: &mut self.fonts, open: &mut self.open, text: &mut self.text, focus_filter: false, focus_find: false, scroll_tree: false };
            folder.show(ui, &mut cx, path.as_deref());
            return;
        }

        self.with(cx_acts, |cx, s| tree::show(ui, cx, s));
    }

    fn with(&mut self, acts: &mut Vec<Act>, f: impl FnOnce(&mut Cx, &mut Session)) {
        let App { th, thumbs, painter, player, settings, fonts, open, text, tabs, now, focus_filter, focus_find, .. } = self;
        if let Some(s) = tabs.get_mut(*now) {
            let mut cx = Cx { th: *th, acts, thumbs, painter, player, settings, fonts, open, text, focus_filter: std::mem::take(focus_filter), focus_find: *focus_find, scroll_tree: false };
            f(&mut cx, s);
            *focus_find = cx.focus_find;
        }
    }

    fn center(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        self.with(acts, |cx, s| match s.view.clone() {
            View::Stage => canvas::show(ui, cx, s, None),
            View::All(k) => grid::show(ui, cx, s, k),
            View::Script(p) => code::show(ui, cx, s, &p),
            View::Tags => raw::show(ui, cx, s),
            View::Char(id) => match s.p.doc.chars.get(&id).map(|c| c.kind) {
                Some(Kind::Font) => media::font(ui, cx, s, id),
                Some(Kind::Sound) => media::sound(ui, cx, s, id),
                Some(Kind::Binary) => media::binary(ui, cx, s, id),
                _ => canvas::show(ui, cx, s, Some(id)),
            },
        });
    }

    fn overlays(&mut self, ctx: &Context, acts: &mut Vec<Act>) {
        let App { th, thumbs, painter, player, settings, fonts, open, text, tabs, now, dialog, find, finding, quick, folder, notes, .. } = self;
        let mut cx = Cx { th: *th, acts, thumbs, painter, player, settings, fonts, open, text, focus_filter: false, focus_find: false, scroll_tree: false };
        if let Some(mut d) = dialog.take()
            && d.show(ctx, &mut cx, tabs.get(*now))
        {
            *dialog = Some(d);
        }

        if *finding {
            let size = ctx.content_rect().size();
            let th = cx.th;
            let before = cx.acts.len();
            let keep = crate::dialogs::window(ctx, &th, "Find in all scripts", (size.x - 120.0).min(860.0), |ui| {
                find.height = (size.y - 260.0).min(540.0);
                find.show(ui, &mut cx, *now, tabs, &folder.files);

                true
            });
            *finding = keep && cx.acts.len() == before && !tabs.is_empty();
        }

        if let (Some(q), Some(s)) = (quick.as_mut(), tabs.get(*now))
            && !q.show(ctx, &mut cx, s)
        {
            *quick = None;
        }

        notices(ctx, &mut cx, notes);
    }

    fn closing(&mut self, ctx: &Context) {
        let asked = ctx.input(|i| i.viewport().close_requested());
        let dirty = self.tabs.iter().any(|s| s.dirty || s.code.dirty());
        if asked && dirty && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Quit);
        }

        let title = match self.tabs.get(self.now) {
            Some(s) => format!("{}{} - Flense", s.title(), pick(s.dirty, "*", "")),
            None => "Flense".to_string(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

#[derive(Clone, Copy)]
enum How {
    Files,
    File,
    Folder,
    Save,
}

fn start_row(ui: &mut Ui, th: &Theme, ic: Glyph, text: &str, keys: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let rect = rect.expand2(vec2(10.0, 0.0));
    if r.hovered() {
        ui.painter().rect_filled(rect, 4.0, pick(r.is_pointer_button_down_on(), th.pressed, th.hover));
    }

    icon(ui.painter(), pos2(rect.left() + 18.0, rect.center().y), ic, th.dim);
    clipped(ui, rect.with_min_x(rect.left() + 36.0), text, FontId::proportional(UI), th.text);
    ui.painter().text(pos2(rect.right() - 10.0, rect.center().y), Align2::RIGHT_CENTER, keys, FontId::proportional(SMALL), th.faint);

    r.clicked()
}

fn recent_row(ui: &mut Ui, th: &Theme, p: &Path, acts: &mut Vec<Act>) {
    let (rect, r) = list_row(ui, th, ROW + 3.0, Sense::click(), false);
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let half = rect.left() + (rect.width() * 0.5).min(260.0);
    let w = clipped(ui, Rect::from_min_max(pos2(rect.left() + 10.0, rect.top()), pos2(half, rect.bottom())), &name, FontId::proportional(UI), th.text);
    let size = std::fs::metadata(p).map(|m| size_text(m.len() as usize)).unwrap_or_default();
    ui.painter().text(pos2(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER, size, FontId::proportional(SMALL), th.faint);
    let dir = p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = std::env::var("HOME").ok().and_then(|h| dir.strip_prefix(&h).map(|d| format!("~{d}"))).unwrap_or(dir);
    clipped(ui, Rect::from_min_max(pos2(rect.left() + 22.0 + w, rect.top()), pos2(rect.right() - 84.0, rect.bottom())), &dir, FontId::proportional(SMALL), th.faint);
    if r.on_hover_text(p.to_string_lossy()).clicked() {
        acts.push(Act::Open(p.to_path_buf()));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ready: Vec<Then> = self.rx.try_iter().collect();
        ready.into_iter().for_each(|f| f(self, &ctx));
        self.thumbs.pump(&ctx);
        self.folder.pump();
        if std::mem::take(&mut self.restyled) {
            self.tabs.iter_mut().for_each(|s| s.code.reshape());
        }

        for p in ctx.input(|i| i.raw.dropped_files.clone()) {
            self.take_path(&ctx, p.path().to_path_buf());
        }

        let mut acts = Vec::new();
        self.shortcuts(&ctx, &mut acts);
        let th = self.th;
        let edge = egui::Frame::NONE.fill(th.panel);
        egui::Panel::top("top").exact_size(TOP).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| self.top(ui, &mut acts));
        egui::Panel::bottom("status").exact_size(FOOT).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| self.status(ui));
        if self.runner.shown {
            egui::Panel::bottom("output-panel").resizable(true).default_size(130.0).size_range(70.0..=500.0).frame(edge).show(ui, |ui| self.runner.show(ui, &th));
        }

        let left = !self.tabs.is_empty() || self.folder.root.is_some();
        if left {
            let shown = egui::Panel::left("left").resizable(true).default_size(272.0).size_range(200.0..=560.0).frame(edge).show(ui, |ui| self.left(ui, &mut acts));
            self.side = shown.response.rect.width();
        }

        let side = self.tabs.get(self.now).is_some_and(|s| matches!(s.view, View::Stage | View::All(_) | View::Char(_)));
        if side {
            egui::Panel::right("right").resizable(true).default_size(272.0).size_range(220.0..=460.0).frame(edge).show(ui, |ui| self.with(&mut acts, |cx, s| inspect::show(ui, cx, s)));
        }

        egui::CentralPanel::no_frame().frame(egui::Frame::NONE.fill(th.stage)).show(ui, |ui| match self.tabs.is_empty() {
            true => self.welcome(ui, &mut acts),
            false => self.center(ui, &mut acts),
        });
        self.overlays(&ctx, &mut acts);
        self.closing(&ctx);
        for a in acts {
            self.run(&ctx, a);
        }
    }
}
