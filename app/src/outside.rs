use egui::{Context, ScrollArea, Ui};
use flense_core::memory::{self, Process};

use crate::app::{Act, Cx};
use crate::dialogs::{footer, window};
use crate::theme::pick;
use crate::widgets::{Look, button, search, small, toggle_row};

pub struct MemoryDlg {
    list: Vec<Process>,
    find: String,
    chosen: Option<u32>,
    fresh: bool,
}

impl MemoryDlg {
    pub fn new() -> MemoryDlg {
        MemoryDlg { list: memory::processes(), find: String::new(), chosen: None, fresh: true }
    }

    pub fn show(&mut self, ctx: &Context, cx: &mut Cx) -> bool {
        let th = cx.th;

        window(ctx, &th, "Find SWFs in a running program", 420.0, |ui| {
            small(ui, "Looks through the program's memory for movies it has loaded.", th.dim);
            ui.add_space(6.0);
            let r = search(ui, &th, &mut self.find, "Program", 420.0);
            if std::mem::take(&mut self.fresh) {
                r.request_focus();
            }

            ui.add_space(6.0);
            let want = self.find.to_lowercase();
            let hits: Vec<&Process> = self.list.iter().filter(|p| p.name.to_lowercase().contains(&want) || p.id.to_string() == want).collect();
            if let [only] = hits.as_slice() {
                self.chosen = Some(only.id);
            }

            ScrollArea::vertical().max_height(300.0).min_scrolled_height(300.0).auto_shrink([false, false]).show_rows(ui, 22.0, hits.len(), |ui, range| {
                for p in &hits[range] {
                    let r = ui.selectable_label(self.chosen == Some(p.id), format!("{}  ({})", p.name, p.id));
                    if r.clicked() {
                        self.chosen = Some(p.id);
                    }
                }
            });
            ui.add_space(12.0);
            let mut keep = true;
            footer(ui, |ui| {
                if button(ui, &th, None, "Search", Look::Main, self.chosen.is_some()).clicked() {
                    cx.acts.extend(self.chosen.map(Act::SearchMemory));
                    keep = false;
                }

                if button(ui, &th, None, "Refresh", Look::Plain, true).clicked() {
                    self.list = memory::processes();
                }

                keep &= !button(ui, &th, None, "Cancel", Look::Plain, true).clicked();
            });

            keep
        })
    }
}

pub struct ProgramDlg {
    pub folder: bool,
    pub ready: bool,
}

impl ProgramDlg {
    fn about(&self, ui: &mut Ui, cx: &mut Cx) -> bool {
        let th = cx.th;
        let text = match self.folder {
            true => "Makes a folder with the movie, Ruffle and a file that starts it. It runs on the same kind of system as this one.",
            false => "Puts the movie inside Adobe's Flash projector, as one file. Flense doesn't come with the projector, so choose your copy of it.",
        };
        ui.add(egui::Label::new(egui::RichText::new(text).color(th.dim)).wrap());
        ui.add_space(8.0);
        if self.folder {
            if !self.ready {
                small(ui, "Ruffle isn't set up yet. Use Run once first.", th.red);
            }

            return self.ready;
        }

        let have = cx.settings.projector.clone().filter(|p| p.is_file());
        ui.horizontal(|ui| {
            if button(ui, &th, None, "Choose projector...", Look::Plain, true).clicked() {
                cx.acts.push(Act::PickProjector);
            }

            small(ui, have.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "none chosen".into()), th.dim);
        });

        have.is_some()
    }

    pub fn show(&mut self, ctx: &Context, cx: &mut Cx) -> bool {
        let th = cx.th;

        window(ctx, &th, "Save as a program", 400.0, |ui| {
            toggle_row(ui, &th, &mut self.folder, &[(false, "One file"), (true, "Folder with Ruffle")]);
            ui.add_space(8.0);
            let ready = self.about(ui, cx);
            ui.add_space(14.0);
            let mut keep = true;
            footer(ui, |ui| {
                if button(ui, &th, None, pick(self.folder, "Choose a folder...", "Save..."), Look::Main, ready).clicked() {
                    cx.acts.push(Act::SaveProgram(self.folder));
                    keep = false;
                }

                keep &= !button(ui, &th, None, "Cancel", Look::Plain, true).clicked();
            });

            keep
        })
    }
}
