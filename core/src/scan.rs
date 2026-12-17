use std::io::Read;
use std::path::Path;

use anyhow::{Result, anyhow};

use crate::document::{Document, Kind};

pub struct Found {
    pub name: String,
    pub data: Vec<u8>,
}

fn size_at(data: &[u8], at: usize) -> Option<usize> {
    let h = data.get(at..at + 13)?;
    let fits = matches!(h[0], b'F' | b'C' | b'Z') && &h[1..3] == b"WS" && (1..=60).contains(&h[3]);
    let full = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
    if !fits || !(21..1 << 30).contains(&full) {
        return None;
    }

    match h[0] {
        b'F' => (at + full <= data.len() && data[at + 8] >> 3 < 32).then_some(full),
        b'C' => {
            if h[8] & 0x0f != 8 || (h[8] as u16 * 256 + h[9] as u16) % 31 != 0 {
                return None;
            }

            let mut z = flate2::read::ZlibDecoder::new(&data[at + 8..]);
            let got = std::io::copy(&mut z, &mut std::io::sink()).ok()? as usize;

            (got + 8 == full).then(|| 8 + z.total_in() as usize)
        }
        _ => {
            let packed = u32::from_le_bytes([h[8], h[9], h[10], h[11]]) as usize;

            (at + 17 + packed <= data.len()).then_some(17 + packed)
        }
    }
}

pub fn carve(data: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 21 < data.len() {
        if data[i + 1] != b'W' || data[i + 2] != b'S' {
            i += 1;
            continue;
        }

        match size_at(data, i) {
            Some(n) => {
                out.push((i, n));
                i += n;
            }
            None => i += 1,
        }
    }

    out
}

pub fn file(path: &Path) -> Result<Vec<Found>> {
    let data = std::fs::read(path)?;
    if data.starts_with(b"PK\x03\x04") {
        return archive(&data);
    }

    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let list = carve(&data);

    Ok(list.iter().map(|(at, n)| Found { name: format!("{stem}_{at:x}.swf"), data: data[*at..at + n].to_vec() }).collect())
}

fn archive(data: &[u8]) -> Result<Vec<Found>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| anyhow!("reading the archive: {e}"))?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let name = f.name().to_string();
        let mut buf = Vec::new();
        if f.is_dir() || f.size() > 1 << 30 || f.read_to_end(&mut buf).is_err() {
            continue;
        }

        out.extend(carve(&buf).into_iter().enumerate().map(|(k, (at, n))| Found {
            name: match k {
                0 => name.clone(),
                k => format!("{name}_{k}.swf"),
            },
            data: buf[at..at + n].to_vec(),
        }));
    }

    Ok(out)
}

pub fn inner(doc: &Document) -> Vec<Found> {
    let binary = doc.chars.values().filter(|c| c.kind == Kind::Binary);

    binary.flat_map(|c| {
        let body = doc.tags[c.tag].body();
        let base = crate::script::index::char_label(doc, c.id);

        carve(body).into_iter().map(move |(at, n)| Found { name: format!("{base}.swf"), data: body[at..at + n].to_vec() })
    }).collect()
}
