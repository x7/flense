use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};
use egui::{Context, FontId, Sense, Ui, vec2};
use flense_core::document::Document;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::glyph;
use crate::settings::{self, Settings};
use crate::theme::{MONO, Theme, pick};
use crate::widgets::{head, small, tool};

const BASE: &str = "https://github.com/ruffle-rs/ruffle/releases/download/v0.8.0/ruffle-0.8.0-";
const KEEP: usize = 5000;

#[derive(Default)]
pub struct Got {
    pub done: AtomicU64,
    pub total: AtomicU64,
}

fn build() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some(("linux-x86_64.tar.gz", "3b11e856b7676fd95ec96175e252675b9a0dfdf9fe4de802f5a4196a399bfb79")),
        ("linux", "aarch64") => Some(("linux-aarch64.tar.gz", "3ca76fb9f300ba7bde57157597885d4dee6024a9214f5755c6b8c018617371b3")),
        ("macos", _) => Some(("macos-universal.tar.gz", "da1527c22e2869274be8af07b7fe04fb8fb2a13a810dfc311722f8b328039e0c")),
        ("windows", "x86_64") => Some(("windows-x86_64.zip", "7833834077b76700dd69e01c0dbd8e7fce735235da555a59f9e83f27793bcf82")),
        _ => None,
    }
}

pub fn full_path(p: &Path) -> PathBuf {
    let full = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let short = full.to_str().and_then(|s| s.strip_prefix(r"\\?\")).filter(|s| !s.starts_with("UNC")).map(PathBuf::from);

    short.unwrap_or(full)
}

pub fn can_fetch() -> bool {
    build().is_some()
}

fn home() -> Option<PathBuf> {
    settings::folder().map(|d| d.join("ruffle"))
}

fn program(dir: &Path) -> Option<PathBuf> {
    let name = format!("ruffle{}", std::env::consts::EXE_SUFFIX);
    let mut queue = vec![dir.to_path_buf()];
    while let Some(d) = queue.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                queue.push(p);
                continue;
            }

            if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(&name)) {
                return Some(p);
            }
        }
    }

    None
}

pub fn player(set: &Settings) -> Option<PathBuf> {
    let own = set.player.clone().filter(|p| p.is_file());
    let name = format!("ruffle{}", std::env::consts::EXE_SUFFIX);
    let on_path = || std::env::var_os("PATH").and_then(|all| std::env::split_paths(&all).map(|d| d.join(&name)).find(|p| p.is_file()));

    own.or_else(|| home().filter(|d| d.is_dir()).and_then(|d| program(&d))).or_else(on_path)
}

pub fn fetch(got: &Got) -> Result<PathBuf> {
    let (name, sum) = build().ok_or_else(|| anyhow!("there is no Ruffle build for this system"))?;
    let dir = home().ok_or_else(|| anyhow!("there is no folder to keep Ruffle in"))?;
    let mut res = ureq::get(format!("{BASE}{name}")).call().context("downloading Ruffle")?;
    let size = res.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    got.total.store(size, Ordering::Relaxed);
    let mut body = res.body_mut().as_reader();
    let mut data = Vec::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = body.read(&mut buf)?;
        if n == 0 {
            break;
        }

        data.extend_from_slice(&buf[..n]);
        got.done.store(data.len() as u64, Ordering::Relaxed);
    }

    let seen: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    if seen != sum {
        bail!("the download is damaged, so it was thrown away");
    }

    std::fs::create_dir_all(&dir)?;
    match name.ends_with(".zip") {
        true => zip::ZipArchive::new(std::io::Cursor::new(data))?.extract(&dir)?,
        false => tar::Archive::new(flate2::read::GzDecoder::new(&data[..])).unpack(&dir)?,
    }

    program(&dir).ok_or_else(|| anyhow!("the download has no Ruffle in it"))
}

#[derive(Default)]
pub struct Runner {
    child: Option<Child>,
    lines: Arc<Mutex<Vec<String>>>,
    pub shown: bool,
}

fn clean(line: &str) -> String {
    let mut out = String::new();
    let mut it = line.chars();
    while let Some(c) = it.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }

        let _ = it.by_ref().find(|c| c.is_ascii_alphabetic());
    }

    match out.split_once("avm_trace: ") {
        Some((_, t)) => t.to_string(),
        None => out,
    }
}

fn listen(from: impl Read + Send + 'static, lines: Arc<Mutex<Vec<String>>>, ctx: Context) {
    std::thread::spawn(move || {
        let mut from = BufReader::new(from);
        let mut raw = Vec::new();
        while from.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
            let text = clean(String::from_utf8_lossy(&raw).trim_end());
            raw.clear();
            let mut all = lines.lock();
            all.push(text);
            if all.len() > KEEP {
                all.drain(..KEEP / 5);
            }

            ctx.request_repaint();
        }
    });
}

impl Runner {
    pub fn start(&mut self, ctx: &Context, player: &Path, doc: &Document) -> Result<()> {
        self.stop();
        let dir = std::env::temp_dir().join(format!("flense-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let name = match doc.title() {
            n if n.is_empty() => "movie.swf".to_string(),
            n => n,
        };
        let file = dir.join(name);
        std::fs::write(&file, doc.to_bytes(doc.header.compression)?)?;
        let mut cmd = Command::new(player);
        if player.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("ruffle")) {
            cmd.arg("--no-gui");
            cmd.env("RUST_LOG", "error,avm_trace=info").env("NO_COLOR", "1");
            let base = doc.path.parent().and_then(|d| url::Url::from_directory_path(full_path(d)).ok());
            base.into_iter().for_each(|u| {
                cmd.arg("--base").arg(u.as_str());
            });
        }

        let mut child = cmd.arg(&file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().with_context(|| format!("starting {}", player.display()))?;
        self.lines = Default::default();
        child.stdout.take().into_iter().for_each(|o| listen(o, self.lines.clone(), ctx.clone()));
        child.stderr.take().into_iter().for_each(|o| listen(o, self.lines.clone(), ctx.clone()));
        self.child = Some(child);
        self.shown = true;

        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn running(&mut self) -> bool {
        let live = self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !live {
            self.child = None;
        }

        live
    }

    pub fn show(&mut self, ui: &mut Ui, th: &Theme) {
        let live = self.running();
        let top = head(ui, th, pick(live, "Output (running)", "Output"));
        let bar = egui::Rect::from_min_max(top.right_top() - vec2(100.0, 0.0), top.right_bottom() - vec2(8.0, 0.0));
        ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center))).scope(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if tool(ui, th, glyph::X, "Close", true, false).clicked() {
                self.shown = false;
            }

            if tool(ui, th, glyph::COPY, "Copy all", true, false).clicked() {
                ui.ctx().copy_text(self.lines.lock().join("\n"));
            }

            if tool(ui, th, glyph::SQUARE, "Stop", live, false).clicked() {
                self.stop();
            }
        });
        let lines = self.lines.lock();
        if lines.is_empty() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                small(ui, "Text from trace() shows up here.", th.faint);
            });
        }

        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::both().id_salt("output").auto_shrink([false, false]).stick_to_bottom(true).show_rows(ui, 17.0, lines.len(), |ui, range| {
            for l in &lines[range] {
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().max(l.chars().count() as f32 * 7.6 + 20.0), 17.0), Sense::hover());
                ui.painter().text(rect.left_center() + vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, l, FontId::monospace(MONO - 1.0), th.text);
            }
        });
        if live {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("flense-{}", std::process::id())));
    }
}
