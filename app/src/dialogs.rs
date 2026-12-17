use std::path::PathBuf;

use egui::{Align2, Context, Key, Sense, Stroke, Ui, vec2};
use flense_core::document::Kind;
use flense_core::export::batch::{self, Format, What};
use swf::Compression;

use crate::app::{Act, Cx};
use crate::cookies::CookieDlg;
use crate::outside::{MemoryDlg, ProgramDlg};
use crate::session::Session;
use crate::theme::{CTRL, Theme, pick, strong};
use crate::widgets::{Look, button, check, combo, count_text, field, label, small, toggle_row};

pub struct ExportDlg {
    rows: Vec<(What, Format, bool, usize)>,
    only: Option<Vec<u16>>,
    scripts: Option<Vec<usize>>,
    zoom: f64,
}

pub struct HeaderDlg {
    version: u8,
    fps: f32,
    size: [f64; 2],
    color: [u8; 3],
    pack: u8,
}

fn name_form(ui: &mut Ui, cx: &mut Cx, text: &mut String, hint: &str, yes: &str, act: impl Fn(String) -> Act) -> bool {
    let th = cx.th;
    field(ui, &th, text, hint, 340.0).request_focus();
    ui.add_space(12.0);
    let ready = !text.trim().is_empty();
    let enter = ui.input(|i| i.key_pressed(Key::Enter)) && ready;
    let mut keep = true;
    footer(ui, |ui| {
        if button(ui, &th, None, yes, Look::Main, ready).clicked() || enter {
            cx.acts.push(act(text.trim().to_string()));
            keep = false;
        }

        if button(ui, &th, None, "Cancel", Look::Plain, true).clicked() {
            keep = false;
        }
    });

    keep
}

pub enum Dialog {
    Export(ExportDlg),
    Header(HeaderDlg),
    Rename(u16, String),
    Class(String, bool),
    Move(String, String),
    Remove { ids: Vec<u16>, extra: Vec<u16>, with: bool },
    Close(u64),
    Quit,
    Player,
    Cookie(CookieDlg),
    Memory(MemoryDlg),
    Program(ProgramDlg),
}

#[derive(Clone)]
pub struct Order {
    pub items: Vec<(What, Format)>,
    pub only: Option<Vec<u16>>,
    pub scripts: Option<Vec<usize>>,
    pub zoom: f64,
}

#[derive(Clone)]
pub struct Header {
    pub version: u8,
    pub fps: f32,
    pub size: [f64; 2],
    pub color: [u8; 3],
    pub compression: Compression,
}

fn count(s: &Session, w: What, only: Option<&Vec<u16>>) -> usize {
    match w {
        What::Scripts => s.p.scripts.list.len(),
        What::Frames => s.p.stage.frame_count(None),
        What::Fla | What::Xfl | What::Xml => 1,
        What::Sounds if only.is_none() => batch::sound_count(&s.p.doc),
        _ => s.p.doc.chars.values().filter(|c| What::of(c.kind) == w && only.is_none_or(|o| o.contains(&c.id))).count(),
    }
}

impl ExportDlg {
    pub fn whole(s: &Session) -> ExportDlg {
        let on = [What::Fla];

        ExportDlg { rows: What::ALL.iter().map(|w| (*w, w.formats()[0], on.contains(w), count(s, *w, None))).filter(|r| r.3 > 0).collect(), only: None, scripts: None, zoom: 1.0 }
    }

    pub fn kind(s: &Session, k: Kind) -> ExportDlg {
        let ids = s.p.doc.chars.values().filter(|c| c.kind == k).map(|c| c.id).collect();

        ExportDlg::chars(s, ids)
    }

    pub fn chars(s: &Session, ids: Vec<u16>) -> ExportDlg {
        let rows = What::ALL.iter().filter(|w| !matches!(w, What::Scripts | What::Frames | What::Fla | What::Xfl | What::Xml)).map(|w| (*w, w.formats()[0], true, count(s, *w, Some(&ids)))).filter(|r| r.3 > 0).collect();

        ExportDlg { rows, only: Some(ids), scripts: None, zoom: 1.0 }
    }

    pub fn scripts(s: &Session, paths: &[String]) -> ExportDlg {
        let list: Vec<usize> = s.p.scripts.list.iter().enumerate().filter(|(_, x)| paths.contains(&x.path)).map(|(i, _)| i).collect();

        ExportDlg { rows: vec![(What::Scripts, Format::Source, true, list.len())], only: None, scripts: Some(list), zoom: 1.0 }
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut Cx) -> bool {
        let th = cx.th;
        let many = self.rows.len() > 1;
        if many && self.only.is_none() {
            ui.horizontal(|ui| {
                if button(ui, &th, None, "Select all", Look::Plain, true).clicked() {
                    self.rows.iter_mut().for_each(|r| r.2 = true);
                }

                if button(ui, &th, None, "Select none", Look::Plain, true).clicked() {
                    self.rows.iter_mut().for_each(|r| r.2 = false);
                }
            });
            ui.add_space(4.0);
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            for (w, f, on, n) in &mut self.rows {
                ui.horizontal(|ui| {
                    ui.set_height(26.0);
                    ui.allocate_ui(vec2(220.0, 26.0), |ui| {
                        ui.set_width(220.0);
                        check(ui, &th, on, w.label(), true);
                        let single = matches!(w, What::Fla | What::Xfl | What::Xml);
                        if !single {
                            small(ui, count_text(*n), th.faint);
                        }
                    });
                    let all = w.formats();
                    match all.len() {
                        1 => {
                            small(ui, all[0].label(), th.dim);
                        }
                        _ => {
                            combo(ui, ("fmt", w.label()), f, all, |x| x.label().to_string(), 150.0);
                        }
                    }
                });
            }
        });
        let scaled = self.rows.iter().any(|r| r.2 && matches!(r.1, Format::Png | Format::Gif | Format::Sheet) && r.0 != What::Images);
        if scaled {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                label(ui, "Scale", th.dim);
                combo(ui, "zoom", &mut self.zoom, &[0.5, 1.0, 2.0, 3.0, 4.0, 8.0], |z| format!("{z}x"), 70.0);
            });
        }

        ui.add_space(12.0);
        let ready = self.rows.iter().any(|r| r.2);
        let mut keep = true;
        footer(ui, |ui| {
            if button(ui, &th, None, "Choose folder...", Look::Main, ready).clicked() {
                let items = self.rows.iter().filter(|r| r.2).map(|r| (r.0, r.1)).collect();
                cx.acts.push(Act::RunExport(Order { items, only: self.only.clone(), scripts: self.scripts.clone(), zoom: self.zoom }));
                keep = false;
            }

            if button(ui, &th, None, "Cancel", Look::Plain, true).clicked() {
                keep = false;
            }
        });

        keep
    }
}

impl HeaderDlg {
    pub fn of(s: &Session) -> HeaderDlg {
        let h = &s.p.doc.header;
        let c = s.p.doc.background.unwrap_or(swf::Color::WHITE);

        HeaderDlg {
            version: h.version,
            fps: h.frame_rate.to_f32(),
            size: [(h.stage_size.x_max - h.stage_size.x_min).to_pixels(), (h.stage_size.y_max - h.stage_size.y_min).to_pixels()],
            color: [c.r, c.g, c.b],
            pack: h.compression as u8,
        }
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut Cx) -> bool {
        let th = cx.th;
        let row = |ui: &mut Ui, name: &str, f: &mut dyn FnMut(&mut Ui)| {
            ui.horizontal(|ui| {
                ui.allocate_ui(vec2(110.0, 26.0), |ui| {
                    ui.set_min_size(vec2(110.0, 26.0));
                    label(ui, name, th.dim);
                });
                f(ui);
            });
        };
        row(ui, "Stage size", &mut |ui| {
            ui.add(egui::DragValue::new(&mut self.size[0]).range(1.0..=8192.0));
            label(ui, "x", th.faint);
            ui.add(egui::DragValue::new(&mut self.size[1]).range(1.0..=8192.0));
        });
        row(ui, "Frame rate", &mut |ui| {
            ui.add(egui::DragValue::new(&mut self.fps).range(0.5..=120.0).speed(0.25));
        });
        row(ui, "Flash version", &mut |ui| {
            ui.add(egui::DragValue::new(&mut self.version).range(1..=50));
        });
        row(ui, "Background", &mut |ui| {
            let r = ui.color_edit_button_srgb(&mut self.color);
            ui.painter().rect_stroke(r.rect, 0.0, egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color), egui::StrokeKind::Outside);
        });
        row(ui, "Compression", &mut |ui| {
            combo(ui, "pack", &mut self.pack, &[0, 1, 2], |p| ["Uncompressed", "Zlib", "LZMA"][p.min(2) as usize].to_string(), 130.0);
        });
        ui.add_space(12.0);
        let mut keep = true;
        footer(ui, |ui| {
            if button(ui, &th, None, "Apply", Look::Main, true).clicked() {
                let compression = [Compression::None, Compression::Zlib, Compression::Lzma][self.pack.min(2) as usize];
                cx.acts.push(Act::SetHeader(Header { version: self.version, fps: self.fps, size: self.size, color: self.color, compression }));
                keep = false;
            }

            if button(ui, &th, None, "Cancel", Look::Plain, true).clicked() {
                keep = false;
            }
        });

        keep
    }
}

pub fn footer(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), CTRL);
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), f);
}

pub fn window(ctx: &Context, th: &Theme, name: &str, width: f32, f: impl FnOnce(&mut Ui) -> bool) -> bool {
    let shade = egui::Area::new(egui::Id::unique("shade")).order(egui::Order::Middle).fixed_pos([0.0, 0.0]);
    shade.show(ctx, |ui| {
        let full = ctx.content_rect();
        ui.allocate_rect(full, Sense::click_and_drag());
        ui.painter().rect_filled(full, 0.0, egui::Color32::from_black_alpha(pick(th.dark, 110, 60)));
    });
    let out = egui::Window::new(name).title_bar(false).resizable(false).collapsible(false).anchor(Align2::CENTER_CENTER, [0.0, -20.0]).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.set_width(width);
        ui.add(egui::Label::new(egui::RichText::new(name).font(strong(14.0)).color(th.text)).truncate());
        ui.add_space(10.0);

        f(ui)
    });
    let escape = ctx.input(|i| i.key_pressed(Key::Escape)) && !egui::Popup::is_any_open(ctx);

    out.and_then(|o| o.inner).unwrap_or(false) && !escape
}

impl Dialog {
    pub fn show(&mut self, ctx: &Context, cx: &mut Cx, s: Option<&Session>) -> bool {
        let th = cx.th;
        match self {
            Dialog::Export(d) => {
                let name = match (&d.only, &d.scripts) {
                    (Some(o), _) => format!("Export {} {}", o.len(), pick(o.len() == 1, "item", "items")),
                    (_, Some(_)) => "Export script".to_string(),
                    _ => "Export file".to_string(),
                };

                window(ctx, &th, &name, 400.0, |ui| d.show(ui, cx))
            }
            Dialog::Header(d) => window(ctx, &th, "File properties", 320.0, |ui| d.show(ui, cx)),
            Dialog::Rename(id, text) => window(ctx, &th, "Export name", 340.0, |ui| {
                let hint = match s.is_some_and(|s| s.p.doc.as3) {
                    true => "Scripts create the symbol through this class. It's made if it doesn't exist.",
                    false => "Scripts use this name to attach or find the symbol.",
                };
                small(ui, hint, th.dim);
                ui.add_space(6.0);

                name_form(ui, cx, text, "Name", "Rename", |n| Act::Rename(*id, n))
            }),
            Dialog::Class(text, iface) => window(ctx, &th, "New class", 340.0, |ui| {
                if s.is_some_and(|s| s.p.doc.as3) {
                    toggle_row(ui, &th, iface, &[(false, "Class"), (true, "Interface")]);
                    ui.add_space(8.0);
                }

                name_form(ui, cx, text, "game.Player", "Create", |n| Act::NewClass(n, *iface))
            }),
            Dialog::Move(from, text) => window(ctx, &th, "Rename class", 340.0, |ui| {
                small(ui, "Everything in this file that uses the class follows along.", th.dim);
                ui.add_space(6.0);

                name_form(ui, cx, text, "game.Player", "Rename", |n| Act::MoveClass(from.clone(), n))
            }),
            Dialog::Remove { ids, extra, with } => {
                let name = match ids.as_slice() {
                    [one] => format!("Remove {}?", s.map(|s| s.name_of(*one)).unwrap_or_default()),
                    _ => format!("Remove {} items?", ids.len()),
                };

                window(ctx, &th, &name, 380.0, |ui| remove(ui, cx, s, ids, extra, with))
            }
            Dialog::Close(id) => {
                let id = *id;

                ask_save(ctx, cx, "Save changes before closing?", Act::SaveThenClose(id), Act::CloseNow(id))
            }
            Dialog::Player => window(ctx, &th, "Running needs a Flash player", 400.0, |ui| {
                let free = crate::run::can_fetch();
                let text = pick(free, "Ruffle is a free one. Flense can download it from GitHub (about 14 to 34 MB) and keep it in its own folder.", "Install Ruffle or any other Flash player, then choose it here.");
                ui.add(egui::Label::new(egui::RichText::new(text).color(th.dim)).wrap());
                ui.add_space(14.0);
                let mut keep = true;
                footer(ui, |ui| {
                    if free && button(ui, &th, None, "Download Ruffle", Look::Main, true).clicked() {
                        cx.acts.push(Act::GetPlayer);
                        keep = false;
                    }

                    if button(ui, &th, None, "Choose a player...", Look::Plain, true).clicked() {
                        cx.acts.push(Act::PickPlayer);
                        keep = false;
                    }

                    if button(ui, &th, None, "Cancel", Look::Plain, true).clicked() {
                        keep = false;
                    }
                });

                keep
            }),
            Dialog::Cookie(d) => d.show(ctx, cx),
            Dialog::Memory(d) => d.show(ctx, cx),
            Dialog::Program(d) => d.show(ctx, cx),
            Dialog::Quit => ask_save(ctx, cx, "Some files have unsaved changes", Act::SaveAllThenQuit, Act::QuitNow),
        }
    }
}

fn ask_save(ctx: &Context, cx: &mut Cx, name: &str, save: Act, drop: Act) -> bool {
    let th = cx.th;

    window(ctx, &th, name, 380.0, |ui| {
        label(ui, "Changes are lost if you don't save them.", th.dim);
        ui.add_space(14.0);
        let mut keep = true;
        footer(ui, |ui| {
            if button(ui, &th, None, "Save", Look::Main, true).clicked() {
                cx.acts.push(save);
                keep = false;
            }

            if button(ui, &th, None, "Cancel", Look::Plain, true).clicked() {
                keep = false;
            }

            if button(ui, &th, None, "Don't save", Look::Plain, true).clicked() {
                cx.acts.push(drop);
                keep = false;
            }
        });

        keep
    })
}

fn remove(ui: &mut Ui, cx: &mut Cx, s: Option<&Session>, ids: &[u16], extra: &[u16], with: &mut bool) -> bool {
    let th = cx.th;
    let users: Vec<String> = s.map(|s| {
        let mut list: Vec<String> = ids.iter().flat_map(|i| s.p.uses.needed_by(*i)).map(|u| match u {
            flense_core::uses::User::Stage => "the main timeline".to_string(),
            flense_core::uses::User::Char(c) => s.name_of(c),
        }).collect();
        list.sort();
        list.dedup();

        list
    }).unwrap_or_default();
    let text = match users.len() {
        0 => "Nothing else in the file places it.".to_string(),
        1..=4 => format!("It is used by {} and will disappear there.", users.join(", ")),
        n => format!("It is used in {n} places and will disappear from all of them."),
    };
    ui.add(egui::Label::new(egui::RichText::new(text).color(th.dim)).wrap());
    if !extra.is_empty() {
        ui.add_space(6.0);
        check(ui, &th, with, &format!("Also remove {} {} only used by it", count_text(extra.len()), pick(extra.len() == 1, "item", "items")), true);
        ui.add_space(2.0);
        let mut names: Vec<String> = extra.iter().take(16).filter_map(|e| s.map(|s| s.name_of(*e))).collect();
        if extra.len() > 16 {
            names.push(format!("and {} more", extra.len() - 16));
        }

        ui.add(egui::Label::new(egui::RichText::new(names.join(", ")).size(11.5).color(th.faint)).wrap());
    }

    ui.add_space(14.0);
    let mut keep = true;
    footer(ui, |ui| {
        if button(ui, &th, None, "Remove", Look::Danger, true).clicked() {
            let list = match *with {
                true => ids.iter().chain(extra).copied().collect(),
                false => ids.to_vec(),
            };
            cx.acts.push(Act::Remove(list));
            keep = false;
        }

        if button(ui, &th, None, "Cancel", Look::Plain, true).clicked() {
            keep = false;
        }
    });

    keep
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Good,
    Bad,
    Info,
}

pub struct Notice {
    pub tone: Tone,
    pub text: String,
    pub detail: String,
    pub born: f64,
    pub open: Option<PathBuf>,
}

pub fn notices(ctx: &Context, cx: &mut Cx, list: &mut Vec<Notice>) {
    let th = cx.th;
    let now = ctx.input(|i| i.time);
    list.retain(|n| now - n.born < pick(n.tone == Tone::Bad, 14.0, 6.0));
    let mut y = -40.0;
    let mut gone = None;
    for (i, n) in list.iter().enumerate().rev().take(4) {
        let area = egui::Area::new(egui::Id::unique(("notice", (n.born * 1000.0) as u64, i))).order(egui::Order::Tooltip).anchor(Align2::RIGHT_BOTTOM, [-14.0, y]);
        let out = area.show(ctx, |ui| {
            let frame = egui::Frame::NONE.fill(th.popup).stroke(Stroke::new(1.0, th.edge)).corner_radius(5.0).inner_margin(egui::Margin::symmetric(12, 10)).shadow(ctx.global_style().visuals.popup_shadow);
            frame.show(ui, |ui| {
                ui.set_width(330.0);
                ui.horizontal_top(|ui| {
                    let (ic, c) = match n.tone {
                        Tone::Good => (crate::glyph::CIRCLE_CHECK, th.green),
                        Tone::Bad => (crate::glyph::CIRCLE_ALERT, th.red),
                        Tone::Info => (crate::glyph::INFO, th.code.kind),
                    };
                    let (at, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
                    crate::widgets::icon(ui.painter(), at.center(), ic, c);
                    ui.vertical(|ui| {
                        ui.set_width(276.0);
                        ui.add(egui::Label::new(egui::RichText::new(&n.text).color(th.text)).wrap());
                        if !n.detail.is_empty() {
                            ui.add(egui::Label::new(egui::RichText::new(&n.detail).size(11.5).color(th.faint)).wrap());
                        }

                        if let Some(p) = &n.open {
                            ui.add_space(4.0);
                            if button(ui, &th, None, "Show folder", Look::Plain, true).clicked() {
                                cx.acts.push(Act::ShowFolder(p.clone()));
                            }
                        }
                    });
                    if crate::widgets::tool(ui, &th, crate::glyph::X, "Dismiss", true, false).clicked() {
                        gone = Some(i);
                    }
                });
            });
        });
        y -= out.response.rect.height() + 8.0;
    }

    if let Some(i) = gone {
        list.remove(i);
    }

    if !list.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(300));
    }

}
