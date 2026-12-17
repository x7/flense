use std::collections::BTreeSet;
use std::sync::OnceLock;

use fontdb::{Database, Family, Query, Stretch, Style, Weight};

use crate::font::FontData;
use crate::import::glyph_of;
use crate::shape;

const EM: f64 = 20480.0;
const ALIKE: [(&[&str], &[&str]); 6] = [
    (&["arial", "helvetica", "helvetica neue", "_sans", "_ゴシック", "arial unicode ms"], &["Arial", "Liberation Sans", "Helvetica", "Nimbus Sans", "FreeSans", "DejaVu Sans"]),
    (&["times new roman", "times", "_serif", "_明朝"], &["Times New Roman", "Liberation Serif", "Times", "Nimbus Roman", "FreeSerif", "DejaVu Serif"]),
    (&["courier new", "courier", "_typewriter", "_等幅"], &["Courier New", "Liberation Mono", "Courier", "Nimbus Mono PS", "FreeMono", "DejaVu Sans Mono"]),
    (&["verdana", "tahoma"], &["Verdana", "DejaVu Sans", "Tahoma"]),
    (&["georgia"], &["Georgia", "Gelasio", "DejaVu Serif"]),
    (&["arial narrow"], &["Arial Narrow", "Liberation Sans Narrow"]),
];

fn system() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();

    DB.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();

        db
    })
}

fn names(name: &str) -> Vec<&str> {
    let low = name.to_lowercase();
    let near = ALIKE.iter().find(|(from, _)| from.contains(&low.as_str())).map(|(_, to)| *to).unwrap_or(&[]);

    [name].into_iter().chain(near.iter().copied()).chain(ALIKE[0].1.iter().copied()).collect()
}

fn fill(out: &mut FontData, db: &Database, id: fontdb::ID, want: &mut BTreeSet<u16>) -> Option<()> {
    db.with_face_data(id, |data, index| {
        let face = ttf_parser::Face::parse(data, index).ok()?;
        let k = EM / face.units_per_em() as f64;
        let got: Vec<u16> = want.iter().copied().filter(|c| char::from_u32(*c as u32).and_then(|c| face.glyph_index(c)).is_some()).collect();
        for code in got {
            let g = glyph_of(&face, code, k).0;
            out.glyphs.push(shape::glyph(&g.shape_records));
            out.codes.push(code);
            out.advances.push(g.advance as f64);
            want.remove(&code);
        }

        if !out.has_layout {
            out.has_layout = true;
            out.ascent = face.ascender() as f64 * k;
            out.descent = face.descender().unsigned_abs() as f64 * k;
            out.leading = face.line_gap().max(0) as f64 * k;
        }

        Some(())
    })?
}

pub fn find(id: u16, name: &str, bold: bool, italic: bool, letters: &BTreeSet<u16>) -> Option<FontData> {
    let db = system();
    let weight = match bold {
        true => Weight::BOLD,
        false => Weight::NORMAL,
    };
    let style = match italic {
        true => Style::Italic,
        false => Style::Normal,
    };
    let families: Vec<Family> = names(name).into_iter().map(Family::Name).chain([Family::SansSerif]).collect();
    let first = db.query(&Query { families: &families, weight, stretch: Stretch::Normal, style }).or_else(|| db.faces().next().map(|f| f.id))?;
    let mut out = FontData::blank(id, Vec::new(), bold, italic);
    out.name = name.to_string();
    out.em = EM;
    let mut want = letters.clone();
    fill(&mut out, db, first, &mut want);
    want.retain(|c| *c > 0x7f && char::from_u32(*c as u32).is_some_and(|c| !c.is_whitespace() && !c.is_control()));
    for f in db.faces() {
        if want.is_empty() {
            break;
        }

        fill(&mut out, db, f.id, &mut want);
    }

    out.index();

    Some(out)
}
