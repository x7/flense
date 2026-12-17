use std::fmt::Write;

use anyhow::{Result, anyhow};
use rayon::prelude::*;
use tiny_skia::Pixmap;

use crate::render::Stage;

pub struct Cell {
    pub name: String,
    pub pix: Pixmap,
    pub full: (u32, u32),
    pub offset: (u32, u32),
}

fn trim(pix: Pixmap) -> (Pixmap, (u32, u32)) {
    let (w, h) = (pix.width(), pix.height());
    let solid = |x: u32, y: u32| pix.pixels()[(y * w + x) as usize].alpha() > 0;
    let top = (0..h).find(|y| (0..w).any(|x| solid(x, *y)));
    let top = match top {
        Some(t) => t,
        None => return (crop(&pix, 0, 0, 1, 1), (0, 0)),
    };
    let bottom = (top..h).rev().find(|y| (0..w).any(|x| solid(x, *y))).unwrap_or(top);
    let left = (0..w).find(|x| (top..=bottom).any(|y| solid(*x, y))).unwrap_or(0);
    let right = (left..w).rev().find(|x| (top..=bottom).any(|y| solid(*x, y))).unwrap_or(left);

    (crop(&pix, left, top, right - left + 1, bottom - top + 1), (left, top))
}

fn crop(pix: &Pixmap, x: u32, y: u32, w: u32, h: u32) -> Pixmap {
    let rect = tiny_skia::IntRect::from_xywh(x as i32, y as i32, w, h);

    rect.and_then(|r| pix.clone_rect(r)).unwrap_or_else(|| pix.clone())
}

pub fn cells(stage: &Stage, id: u16, zoom: f64) -> Vec<Cell> {
    let view = stage.full_bounds(id);
    let label = crate::script::index::char_label(&stage.doc, id);

    (0..stage.frame_count(Some(id))).into_par_iter().filter_map(|f| {
        let pix = stage.render_char(id, f, view, zoom)?;
        let full = (pix.width(), pix.height());
        let (pix, offset) = trim(pix);

        Some(Cell { name: format!("{label}/{:04}", f + 1), pix, full, offset })
    }).collect()
}

struct Slot {
    cell: usize,
    x: u32,
    y: u32,
}

fn place(cells: &[Cell], order: &[usize], width: u32, gap: u32) -> (Vec<Slot>, u32) {
    let (mut x, mut y, mut row) = (gap, gap, 0);
    let mut out = Vec::with_capacity(order.len());
    for &i in order {
        let (w, h) = (cells[i].pix.width(), cells[i].pix.height());
        if x + w + gap > width && x > gap {
            x = gap;
            y += row + gap;
            row = 0;
        }

        out.push(Slot { cell: i, x, y });
        x += w + gap;
        row = row.max(h);
    }

    (out, y + row + gap)
}

pub fn pack(cells: &[Cell], image: &str) -> Result<(Pixmap, String)> {
    let mut seen: Vec<usize> = Vec::new();
    let mut same = vec![0; cells.len()];
    for (i, c) in cells.iter().enumerate() {
        let twin = seen.iter().copied().find(|j| cells[*j].pix == c.pix);
        same[i] = twin.unwrap_or(i);
        if twin.is_none() {
            seen.push(i);
        }
    }

    seen.sort_by_key(|i| std::cmp::Reverse(cells[*i].pix.height()));
    let area: u64 = seen.iter().map(|i| (cells[*i].pix.width() as u64 + 2) * (cells[*i].pix.height() as u64 + 2)).sum();
    let widest = seen.iter().map(|i| cells[*i].pix.width()).max().unwrap_or(1) + 4;
    let width = ((area as f64).sqrt().ceil() as u32).max(widest).next_power_of_two();
    let (slots, height) = place(cells, &seen, width, 2);
    let mut sheet = Pixmap::new(width, height).filter(|_| height <= 16384 && width <= 16384).ok_or_else(|| anyhow!("the sheet would be larger than 16384 px, try a smaller scale"))?;
    for s in &slots {
        let c = &cells[s.cell];
        sheet.draw_pixmap(s.x as i32, s.y as i32, c.pix.as_ref(), &Default::default(), Default::default(), None);
    }

    let mut json = String::from("{\n  \"frames\": {\n");
    for (i, c) in cells.iter().enumerate() {
        let at = slots.iter().find(|s| s.cell == same[i]).ok_or_else(|| anyhow!("lost frame {i}"))?;
        let (w, h) = (c.pix.width(), c.pix.height());
        let tail = match i + 1 == cells.len() {
            true => "",
            false => ",",
        };
        let _ = writeln!(
            json,
            "    \"{}\": {{\"frame\": {{\"x\": {}, \"y\": {}, \"w\": {w}, \"h\": {h}}}, \"rotated\": false, \"trimmed\": {}, \"spriteSourceSize\": {{\"x\": {}, \"y\": {}, \"w\": {w}, \"h\": {h}}}, \"sourceSize\": {{\"w\": {}, \"h\": {}}}}}{tail}",
            c.name.replace('"', ""), at.x, at.y, (w, h) != c.full, c.offset.0, c.offset.1, c.full.0, c.full.1
        );
    }

    let _ = write!(json, "  }},\n  \"meta\": {{\"app\": \"Flense\", \"image\": \"{image}\", \"format\": \"RGBA8888\", \"size\": {{\"w\": {width}, \"h\": {height}}}, \"scale\": \"1\"}}\n}}\n");

    Ok((sheet, json))
}
