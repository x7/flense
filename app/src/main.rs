#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod canvas;
mod code;
mod cookies;
mod crumbs;
mod dialogs;
mod find;
mod folder;
mod glyph;
mod grid;
mod grip;
mod inspect;
mod media;
mod menus;
mod outside;
mod paint;
mod raw;
mod run;
mod session;
mod settings;
mod sound;
mod theme;
mod timeline;
mod tree;
mod voice;
mod widgets;
mod work;

use std::path::PathBuf;

fn main() -> eframe::Result {
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/flense.png")).expect("the icon is a PNG");
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Flense").with_app_id("flense").with_inner_size([1360.0, 860.0]).with_min_inner_size([900.0, 560.0]).with_drag_and_drop(true).with_icon(icon),
        ..Default::default()
    };

    eframe::run_native("Flense", opts, Box::new(move |cc| Ok(Box::new(app::App::new(cc, files)))))
}
