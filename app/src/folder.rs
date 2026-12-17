use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use egui::{Context, FontId, Rect, Sense, Ui, pos2};

use crate::app::{Act, Cx};
use crate::glyph;
use crate::theme::{ROW, SMALL, UI};
use crate::widgets::{Look, button, clipped, count_text, icon, list_row, search, small, tool};

#[derive(Default)]
pub struct Folder {
    pub root: Option<PathBuf>,
    pub files: Arc<Vec<PathBuf>>,
    rx: Option<Receiver<Vec<PathBuf>>>,
    filter: String,
    shown: Vec<usize>,
    built: Option<(usize, String)>,
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut queue = vec![root.to_path_buf()];
    while let Some(d) = queue.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let path = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => queue.push(path),
                Ok(_) if path.extension().is_some_and(|x| ["swf", "swc"].iter().any(|e| x.eq_ignore_ascii_case(e))) => out.push(path),
                _ => {}
            }
        }
    }

    out.sort();

    out
}

impl Folder {
    pub fn open(&mut self, ctx: &Context, root: PathBuf) {
        let (tx, rx) = channel();
        self.root = Some(root.clone());
        self.files = Arc::default();
        self.built = None;
        self.rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(walk(&root));
            ctx.request_repaint();
        });
    }

    pub fn pump(&mut self) {
        if let Some(list) = self.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.files = Arc::new(list);
            self.built = None;
            self.rx = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Cx, now: Option<&Path>) {
        let th = cx.th;
        let root = match self.root.clone() {
            Some(r) => r,
            None => {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    if button(ui, &th, glyph::FOLDER_OPEN, "Open folder...", Look::Plain, true).clicked() {
                        cx.acts.push(Act::PickFolder);
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    small(ui, "Lists every SWF inside it", th.faint);
                });
                return;
            }
        };
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(4.0);
            let w = ui.available_width() - 36.0;
            search(ui, &th, &mut self.filter, "Filter files", w);
            if tool(ui, &th, glyph::FOLDER_OPEN, "Open another folder", true, false).clicked() {
                cx.acts.push(Act::PickFolder);
            }
        });
        let want = (self.files.len(), self.filter.to_lowercase());
        if self.built.as_ref() != Some(&want) {
            self.shown = self.files.iter().enumerate().filter(|(_, p)| want.1.is_empty() || p.to_string_lossy().to_lowercase().contains(&want.1)).map(|(i, _)| i).collect();
            self.built = Some(want);
        }

        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let text = match self.rx.is_some() {
                true => "Looking for SWFs...".to_string(),
                false => format!("{} SWFs in {}", count_text(self.shown.len()), root.file_name().unwrap_or(root.as_os_str()).to_string_lossy()),
            };
            small(ui, text, th.faint);
        });
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().id_salt("folder").auto_shrink([false, false]).show_rows(ui, ROW, self.shown.len(), |ui, range| {
            for i in range {
                let p = &self.files[self.shown[i]];
                let (rect, r) = list_row(ui, &th, ROW, Sense::click(), now == Some(p.as_path()));
                icon(ui.painter(), pos2(rect.left() + 20.0, rect.center().y), glyph::MOVIE, th.ink.plain);
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let w = clipped(ui, Rect::from_min_max(pos2(rect.left() + 34.0, rect.top()), pos2(rect.right() - 10.0, rect.bottom())), &name, FontId::proportional(UI), th.text);
                let dir = p.parent().and_then(|d| d.strip_prefix(&root).ok()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                let left = rect.left() + 42.0 + w;
                if left < rect.right() - 30.0 {
                    clipped(ui, Rect::from_min_max(pos2(left, rect.top()), pos2(rect.right() - 10.0, rect.bottom())), &dir, FontId::proportional(SMALL), th.faint);
                }

                if r.clicked() {
                    cx.acts.push(Act::Open(p.clone()));
                }

                r.on_hover_text(p.to_string_lossy());
            }
        });
    }
}
