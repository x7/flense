use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

use egui::{Align2, Color32, Context, FontId, Key, Rect, Sense, Ui, pos2, vec2};
use flense_core::document::Document;
use flense_core::script::index::{Scripts, Spot};
use rayon::prelude::*;

use crate::app::{Act, Cx};
use crate::glyph::Glyph;
use crate::session::{Parsed, Session, View, icon_of, ink_of, script_icon, script_ink};
use crate::theme::{MONO, ROW, SMALL, Theme, UI, pick, strong};
use crate::widgets::{Look, button, check, clipped, combo, count_text, icon, list_row, search, small};

#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    File,
    Open,
    Folder,
}

#[derive(Clone)]
enum Place {
    Open(u64),
    Disk(PathBuf),
}

struct Hit {
    place: Place,
    file: String,
    path: String,
    class: bool,
    lines: Vec<(usize, String)>,
}

pub struct FindAll {
    pub query: String,
    pub scope: Scope,
    exact: bool,
    ran: Option<(String, Scope, bool, u64)>,
    hits: Vec<Hit>,
    total: usize,
    rx: Option<Receiver<Vec<Hit>>>,
    stop: Arc<AtomicBool>,
    seen: Arc<AtomicUsize>,
    pub focus: bool,
    pub height: f32,
}

impl Default for FindAll {
    fn default() -> FindAll {
        FindAll { query: String::new(), scope: Scope::File, exact: false, ran: None, hits: Vec::new(), total: 0, rx: None, stop: Default::default(), seen: Default::default(), focus: true, height: 400.0 }
    }
}

const CAP: usize = 20000;

fn scan(doc: &Document, scripts: &Scripts, place: &Place, want: &str, exact: bool, stop: &AtomicBool) -> Vec<Hit> {
    scripts.list.par_iter().filter(|_| !stop.load(Ordering::Relaxed)).filter_map(|s| {
        let text = scripts.source(doc, s).ok()?;
        let lines: Vec<(usize, String)> = text.lines().enumerate().filter(|(_, l)| match exact {
            true => l.contains(want),
            false => l.to_lowercase().contains(want),
        }).map(|(i, l)| (i, l.trim().chars().take(240).collect())).take(200).collect();

        (!lines.is_empty()).then(|| Hit { place: place.clone(), file: doc.title(), path: s.path.clone(), class: matches!(s.spot, Spot::Class { .. }), lines })
    }).collect()
}

impl FindAll {
    fn start(&mut self, ctx: &Context, now: usize, all: &[Session], files: &[PathBuf]) {
        self.stop.store(true, Ordering::Relaxed);
        self.stop = Default::default();
        self.seen = Default::default();
        self.hits.clear();
        self.total = 0;
        let want = match self.exact {
            true => self.query.clone(),
            false => self.query.to_lowercase(),
        };
        let open: Vec<(Parsed, u64)> = all.iter().enumerate().filter(|(i, _)| self.scope == Scope::Open || (self.scope == Scope::File && *i == now)).map(|(_, s)| (s.p.clone(), s.id)).collect();
        let files: Vec<PathBuf> = match self.scope {
            Scope::Folder => files.to_vec(),
            _ => Vec::new(),
        };
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let (stop, seen, exact, ctx) = (self.stop.clone(), self.seen.clone(), self.exact, ctx.clone());
        std::thread::spawn(move || {
            for (p, id) in open {
                let _ = tx.send(scan(&p.doc, &p.scripts, &Place::Open(id), &want, exact, &stop));
                ctx.request_repaint();
            }

            for f in files {
                if stop.load(Ordering::Relaxed) {
                    return;
                }

                let got = Document::open(&f).map(|d| {
                    let scripts = Scripts::of(&d);

                    scan(&d, &scripts, &Place::Disk(f), &want, exact, &stop)
                });
                seen.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(got.unwrap_or_default());
                ctx.request_repaint();
            }
        });
    }

    fn drain(&mut self) {
        let mut done = false;
        while let Some(r) = self.rx.as_ref().map(|r| r.try_recv()) {
            match r {
                Ok(mut list) => {
                    self.total += list.iter().map(|h| h.lines.len()).sum::<usize>();
                    self.hits.append(&mut list);
                }
                Err(e) => {
                    done = e == std::sync::mpsc::TryRecvError::Disconnected;
                    break;
                }
            }
        }

        if self.total > CAP {
            self.stop.store(true, Ordering::Relaxed);
        }

        if done {
            self.rx = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Cx, now: usize, all: &[Session], files: &[PathBuf]) {
        let th = cx.th;
        self.drain();
        ui.horizontal(|ui| {
            let r = search(ui, &th, &mut self.query, "Find in scripts", 300.0);
            if std::mem::take(&mut self.focus) {
                r.request_focus();
            }

            let name = |s: Scope| match s {
                Scope::File => "This file",
                Scope::Open => "All open files",
                Scope::Folder => "Whole folder",
            }.to_string();
            let options = match files.is_empty() {
                true => vec![Scope::File, Scope::Open],
                false => vec![Scope::File, Scope::Open, Scope::Folder],
            };
            combo(ui, "scope", &mut self.scope, &options, name, 120.0);
            check(ui, &th, &mut self.exact, "Match case", true);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let auto = self.scope != Scope::Folder && self.query.trim().len() > 1;
            let stamp = all.get(now).map(|s| s.stamp).unwrap_or(0);
            let want = (self.query.clone(), self.scope, self.exact, stamp);
            let press = self.scope == Scope::Folder && button(ui, &th, None, "Search", Look::Main, !self.query.is_empty()).clicked();
            if (auto && self.ran.as_ref() != Some(&want)) || ((enter || press) && !self.query.is_empty()) {
                self.ran = Some(want);
                self.start(ui.ctx(), now, all, files);
            }
        });
        ui.add_space(4.0);
        let text = match (self.rx.is_some(), self.scope, self.total) {
            (true, Scope::Folder, n) => format!("{} matches, searched {} of {} files", count_text(n), self.seen.load(Ordering::Relaxed), files.len()),
            (true, ..) => "Searching...".into(),
            (_, _, 0) if self.ran.is_some() => "No results".into(),
            (_, _, 0) => "Type at least two letters".into(),
            (_, _, n) => format!("{} matches in {} scripts", count_text(n), count_text(self.hits.len())),
        };
        small(ui, text, th.dim);
        ui.add_space(4.0);
        self.results(ui, cx);
    }

    fn results(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let th = cx.th;
        let index: Vec<(usize, Option<usize>)> = self.hits.iter().enumerate().flat_map(|(i, h)| std::iter::once((i, None)).chain((0..h.lines.len()).map(move |l| (i, Some(l))))).collect();
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().id_salt("hits").auto_shrink([false, false]).max_height(self.height).min_scrolled_height(self.height).show_rows(ui, ROW, index.len(), |ui, range| {
            for (h, l) in &index[range] {
                let hit = &self.hits[*h];
                let (rect, r) = list_row(ui, &th, ROW, Sense::click(), false);

                let y = rect.center().y;
                match l {
                    None => {
                        let name = hit.path.rsplit('/').next().unwrap_or(&hit.path);
                        icon(ui.painter(), pos2(rect.left() + 14.0, y), script_icon(name, hit.class), script_ink(&th, name, hit.class));
                        let w = clipped(ui, Rect::from_min_max(pos2(rect.left() + 28.0, rect.top()), rect.right_bottom()), &hit.path, strong(UI - 0.5), th.text);
                        ui.painter().text(pos2(rect.left() + 38.0 + w, y), Align2::LEFT_CENTER, &hit.file, FontId::proportional(SMALL), th.faint);
                    }
                    Some(l) => {
                        let (n, text) = &hit.lines[*l];
                        ui.painter().text(pos2(rect.left() + 62.0, y), Align2::RIGHT_CENTER, n + 1, FontId::monospace(SMALL), th.faint);
                        clipped(ui, Rect::from_min_max(pos2(rect.left() + 72.0, rect.top()), rect.right_bottom()), text, FontId::monospace(MONO - 1.0), th.text);
                    }
                }

                if r.clicked() {
                    let line = l.map(|l| hit.lines[l].0).unwrap_or(hit.lines[0].0);
                    cx.acts.push(match &hit.place {
                        Place::Open(id) => Act::Jump(*id, hit.path.clone(), line),
                        Place::Disk(p) => Act::OpenAt(p.clone(), hit.path.clone(), line),
                    });
                }
            }
        });
    }
}

type Found = (String, String, (Glyph, Color32), View);

#[derive(Default)]
pub struct Quick {
    query: String,
    at: usize,
    list: Vec<Found>,
    ran: Option<(String, u64)>,
}

fn score(text: &str, want: &str) -> Option<usize> {
    let low = text.to_lowercase();
    if let Some(i) = low.find(want) {
        return Some(i.min(40) + text.len() / 8);
    }

    let mut chars = low.chars();
    let all = want.chars().all(|w| chars.any(|c| c == w));

    all.then(|| 200 + text.len())
}

fn rank_of(e: &Found, want: &str, dotted: &str) -> Option<usize> {
    let whole = || score(&format!("{}.{}", e.1, e.0), dotted);

    score(&e.0, want).or_else(|| whole().map(|n| n + 60))
}

impl Quick {
    fn refill(&mut self, th: &Theme, s: &Session) {
        let want = self.query.trim().to_lowercase();
        let dotted = want.replace('/', ".");
        let chars = s.p.doc.chars.values().filter(|c| !crate::tree::holder(c)).map(|c| (s.name_of(c.id), c.id.to_string(), (icon_of(c.kind), ink_of(th, c.kind)), View::Char(c.id)));
        let scripts = s.p.scripts.list.iter().map(|x| {
            let (dir, name) = x.path.rsplit_once('/').unwrap_or(("", &x.path));
            let class = matches!(x.spot, Spot::Class { .. });

            (name.to_string(), dir.replace('/', "."), (script_icon(name, class), script_ink(th, name, class)), View::Script(x.path.clone()))
        });
        let mut list: Vec<(usize, Found)> = chars.chain(scripts).filter_map(|e| {
            let rank = match (want.is_empty(), e.1 == want) {
                (true, _) => return None,
                (_, true) => 0,
                _ => rank_of(&e, &want, &dotted)?,
            };

            Some((rank, e))
        }).collect();
        list.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.0.cmp(&b.1.0)));
        self.list = list.into_iter().take(200).map(|e| e.1).collect();
        self.at = 0;
    }

    pub fn show(&mut self, ctx: &Context, cx: &mut Cx, s: &Session) -> bool {
        let th = cx.th;
        let want = (self.query.clone(), s.stamp);
        if self.ran.as_ref() != Some(&want) {
            self.refill(&th, s);
            self.ran = Some(want);
        }

        let mut keep = !ctx.input(|i| i.key_pressed(Key::Escape));
        let (down, up, enter) = ctx.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, Key::ArrowDown), i.consume_key(egui::Modifiers::NONE, Key::ArrowUp), i.key_pressed(Key::Enter)));
        let n = self.list.len();
        if n > 0 {
            self.at = (self.at + down as usize + (n - 1) * up as usize) % n;
        }

        let mut picked = self.list.get(self.at).filter(|_| enter).map(|e| e.3.clone());
        let frame = egui::Frame::window(&ctx.global_style()).inner_margin(6.0);
        let out = egui::Area::new(egui::Id::unique("quick")).order(egui::Order::Foreground).anchor(Align2::CENTER_TOP, [0.0, 64.0]).show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(560.0);
                let r = search(ui, &th, &mut self.query, "Go to a symbol, script or id", 560.0);
                r.request_focus();
                ui.spacing_mut().item_spacing.y = 0.0;
                if n == 0 && !self.query.trim().is_empty() {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(9.0);
                        small(ui, "No matches", th.faint);
                    });
                    ui.add_space(4.0);
                }

                if n == 0 {
                    return;
                }

                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(340.0).min_scrolled_height((n as f32 * 26.0).min(340.0)).show_rows(ui, 26.0, n, |ui, range| {
                    for i in range {
                        let e = &self.list[i];
                        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
                        if i == self.at || r.hovered() {
                            ui.painter().rect_filled(rect, 3.0, pick(i == self.at, th.selected, th.hover));
                        }

                        if i == self.at && (down || up) {
                            ui.scroll_to_rect(rect, None);
                        }

                        icon(ui.painter(), pos2(rect.left() + 15.0, rect.center().y), e.2.0, e.2.1);
                        let w = clipped(ui, Rect::from_min_max(pos2(rect.left() + 31.0, rect.top()), pos2(rect.right() - 120.0, rect.bottom())), &e.0, FontId::proportional(UI), th.text);
                        clipped(ui, Rect::from_min_max(pos2(rect.left() + 40.0 + w, rect.top()), pos2(rect.right() - 8.0, rect.bottom())), &e.1, FontId::proportional(SMALL), th.faint);
                        if r.clicked() {
                            picked = Some(e.3.clone());
                        }
                    }
                });
            });
        });
        if ctx.input(|i| i.pointer.any_pressed()) && !out.response.contains_pointer() {
            keep = false;
        }

        if let Some(v) = picked {
            cx.acts.push(Act::Go(v));
            keep = false;
        }

        keep
    }
}
