use std::collections::HashMap;

use swf::{Color, EditText, FontFlag, FontInfoFlag, Tag, TagCode, Text, TextAlign};

use crate::document::Document;
use crate::geom::{Bounds, Mat};
use crate::shape::{Seg, glyph};

#[derive(Clone, Debug, Default)]
pub struct FontData {
    pub id: u16,
    pub name: String,
    pub bold: bool,
    pub italic: bool,
    pub em: f64,
    pub glyphs: Vec<Vec<Seg>>,
    pub codes: Vec<u16>,
    pub advances: Vec<f64>,
    pub ascent: f64,
    pub descent: f64,
    pub leading: f64,
    pub has_layout: bool,
    pub kerning: Vec<(u16, u16, f64)>,
    lookup: HashMap<u16, usize>,
}

impl FontData {
    pub fn blank(id: u16, codes: Vec<u16>, bold: bool, italic: bool) -> FontData {
        FontData { id, codes, bold, italic, ..Default::default() }
    }

    pub fn load(doc: &Document, id: u16) -> Option<FontData> {
        let mut font = match doc.parse_char(id)? {
            Tag::DefineFont(f) => FontData { em: 1024.0, glyphs: f.glyphs.iter().map(|g| glyph(g)).collect(), ..Default::default() },
            Tag::DefineFont2(f) => {
                let em = match f.version {
                    3 => 20480.0,
                    _ => 1024.0,
                };
                let layout = f.layout.as_ref();

                FontData {
                    name: doc.text(f.name).trim_end_matches('\0').to_string(),
                    bold: f.flags.contains(FontFlag::IS_BOLD),
                    italic: f.flags.contains(FontFlag::IS_ITALIC),
                    em,
                    glyphs: f.glyphs.iter().map(|g| glyph(&g.shape_records)).collect(),
                    codes: f.glyphs.iter().map(|g| g.code).collect(),
                    advances: f.glyphs.iter().map(|g| g.advance as f64).collect(),
                    ascent: layout.map(|l| l.ascent as f64).unwrap_or(0.0),
                    descent: layout.map(|l| l.descent as f64).unwrap_or(0.0),
                    leading: layout.map(|l| l.leading as f64).unwrap_or(0.0),
                    has_layout: layout.is_some(),
                    kerning: layout.map(|l| l.kerning.iter().map(|k| (k.left_code, k.right_code, k.adjustment.get() as f64)).collect()).unwrap_or_default(),
                    ..Default::default()
                }
            }
            _ => return None,
        };

        font.id = id;
        font.read_info(doc);
        font.index();

        Some(font)
    }

    fn read_info(&mut self, doc: &Document) {
        if !self.codes.is_empty() {
            return;
        }

        let infos = doc.tags.iter().filter(|t| matches!(t.kind(), Some(TagCode::DefineFontInfo | TagCode::DefineFontInfo2)) && t.lead_id() == Some(self.id));
        for tag in infos {
            if let Ok(Tag::DefineFontInfo(info)) = tag.parse(doc.version()) {
                self.name = doc.text(info.name);
                self.bold = info.flags.contains(FontInfoFlag::IS_BOLD);
                self.italic = info.flags.contains(FontInfoFlag::IS_ITALIC);
                self.codes = info.code_table.clone();
            }
        }
    }

    pub fn index(&mut self) {
        self.lookup = self.codes.iter().enumerate().rev().map(|(i, c)| (*c, i)).collect();
    }

    pub fn index_of(&self, code: u16) -> Option<usize> {
        self.lookup.get(&code).copied()
    }

    fn advance(&self, idx: usize) -> f64 {
        self.advances.get(idx).map(|a| a / self.em).unwrap_or(0.6)
    }

    fn metrics(&self) -> (f64, f64, f64) {
        match self.has_layout {
            true => (self.ascent / self.em, self.descent / self.em, self.leading / self.em),
            false => (0.9, 0.22, 0.0),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Letter {
    pub font: u16,
    pub glyph: usize,
    pub at: Mat,
    pub color: Color,
}

pub trait Fonts {
    fn font(&self, id: u16) -> Option<std::sync::Arc<FontData>>;
    fn font_named(&self, name: &str, bold: bool, italic: bool) -> Option<std::sync::Arc<FontData>>;
    fn device(&self, name: &str, bold: bool, italic: bool) -> Option<std::sync::Arc<FontData>>;
}

fn letter_mat(size: f64, em: f64, x: f64, y: f64) -> Mat {
    let s = size / em * 20.0;

    Mat { a: s, b: 0.0, c: 0.0, d: s, tx: x, ty: y }
}

pub fn static_letters(text: &Text, fonts: &dyn Fonts) -> Vec<Letter> {
    let base = Mat::from_swf(&text.matrix);
    let mut out = Vec::new();
    let (mut font, mut size, mut color) = (0, 12.0, Color::BLACK);
    let (mut x, mut y) = (0.0, 0.0);
    for rec in &text.records {
        font = rec.font_id.unwrap_or(font);
        color = rec.color.unwrap_or(color);
        size = rec.height.map(|h| h.to_pixels()).unwrap_or(size);
        x = rec.x_offset.map(|v| v.to_pixels()).unwrap_or(x);
        y = rec.y_offset.map(|v| v.to_pixels()).unwrap_or(y);
        let em = fonts.font(font).map(|f| f.em).unwrap_or(1024.0);
        for g in &rec.glyphs {
            out.push(Letter { font, glyph: g.index as usize, at: base.then(&letter_mat(size, em, x, y)), color });
            x += g.advance as f64 / 20.0;
        }
    }

    out
}

pub fn static_string(text: &Text, fonts: &dyn Fonts) -> String {
    let mut out = String::new();
    let mut font = 0;
    for (i, rec) in text.records.iter().enumerate() {
        if i > 0 && rec.y_offset.is_some() {
            out.push('\n');
        }

        font = rec.font_id.unwrap_or(font);
        let data = fonts.font(font);
        for g in &rec.glyphs {
            let code = data.as_ref().and_then(|f| f.codes.get(g.index as usize).copied()).unwrap_or(0xfffd);
            out.push(char::from_u32(code as u32).unwrap_or('\u{fffd}'));
        }
    }

    out
}

#[derive(Clone, Debug)]
pub struct Style {
    pub font: Option<u16>,
    pub face: Option<String>,
    pub size: f64,
    pub color: Color,
    pub bold: bool,
    pub italic: bool,
    pub align: TextAlign,
}

#[derive(Clone, Debug)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.find(&format!("{name}="))? + name.len() + 1;
    let rest = &tag[at..];
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));

    match quote {
        Some(q) => rest[1..].split(q).next(),
        None => rest.split_whitespace().next(),
    }
}

pub fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&nbsp;", "\u{a0}").replace("&amp;", "&")
}

fn open_tag(tag: &str, style: &Style) -> Style {
    let mut next = style.clone();
    let name = tag.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    match name.as_str() {
        "b" => next.bold = true,
        "i" => next.italic = true,
        "p" => {
            next.align = match attr(tag, "align").unwrap_or("").to_ascii_lowercase().as_str() {
                "center" => TextAlign::Center,
                "right" => TextAlign::Right,
                "justify" => TextAlign::Justify,
                "left" => TextAlign::Left,
                _ => style.align,
            }
        }
        "font" => {
            next.size = attr(tag, "size").and_then(|s| s.parse().ok()).unwrap_or(style.size);
            next.face = attr(tag, "face").map(str::to_string).or(next.face);
            let rgb = attr(tag, "color").and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok());
            next.color = rgb.map(|v| Color::from_rgb(v, 255)).unwrap_or(style.color);
        }
        _ => {}
    }

    next
}

pub fn parse_html(html: &str, base: Style) -> Vec<Run> {
    let mut out = Vec::new();
    let mut stack = vec![base];
    let mut rest = html;
    while !rest.is_empty() {
        let style = stack.last().cloned().unwrap_or_else(|| unreachable!());
        let cut = rest.find('<').unwrap_or(rest.len());
        if cut > 0 {
            out.push(Run { text: unescape(&rest[..cut]).replace(['\r', '\n'], ""), style });
            rest = &rest[cut..];
            continue;
        }

        let close = rest.find('>').unwrap_or(rest.len() - 1);
        let tag = &rest[1..close];
        rest = &rest[close + 1..];
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("br") || lower.starts_with("sbr") {
            out.push(Run { text: "\n".into(), style });
            continue;
        }

        if matches!(lower.as_str(), "/p" | "/li") {
            out.push(Run { text: "\n".into(), style: style.clone() });
        }

        if lower.starts_with('/') && stack.len() > 1 {
            stack.pop();
            continue;
        }

        if !lower.starts_with('/') && !lower.ends_with('/') {
            stack.push(open_tag(tag, &style));
        }
    }

    out
}

pub fn runs(doc: &Document, edit: &EditText) -> Vec<Run> {
    let style = Style {
        font: edit.font_id(),
        face: edit.font_class().map(|c| doc.text(c)),
        size: edit.height().map(|h| h.to_pixels()).unwrap_or(12.0),
        color: edit.color().unwrap_or(Color::BLACK),
        bold: false,
        italic: false,
        align: edit.layout().map(|l| l.align).unwrap_or_default(),
    };
    let text = edit.initial_text().map(|t| doc.text(t)).unwrap_or_default();

    match edit.is_html() {
        true => parse_html(&text, style),
        false => vec![Run { text: text.replace("\r\n", "\n").replace('\r', "\n"), style }],
    }
}

struct Line {
    letters: Vec<(Letter, bool)>,
    width: f64,
    ascent: f64,
    descent: f64,
    leading: f64,
    align: TextAlign,
}

impl Line {
    fn new(align: TextAlign) -> Line {
        Line { letters: Vec::new(), width: 0.0, ascent: 0.0, descent: 0.0, leading: 0.0, align }
    }

    fn split_at_space(&mut self) -> Line {
        let mut next = Line::new(self.align);
        next.ascent = self.ascent;
        next.descent = self.descent;
        next.leading = self.leading;
        let cut = self.letters.iter().rposition(|(_, space)| *space).map(|i| i + 1).unwrap_or(self.letters.len());
        let moved = self.letters.split_off(cut);
        let shift = moved.first().map(|(l, _)| l.at.tx).unwrap_or(self.width);
        next.width = self.width - shift;
        self.width = shift;
        next.letters = moved;
        for (l, _) in &mut next.letters {
            l.at.tx -= shift;
        }

        next
    }
}

fn pick_font(fonts: &dyn Fonts, style: &Style) -> Option<std::sync::Arc<FontData>> {
    let named = style.face.as_ref().and_then(|f| fonts.font_named(f, style.bold, style.italic));

    let own = named.or_else(|| style.font.and_then(|id| fonts.font(id)));
    if own.as_ref().is_some_and(|f| !f.glyphs.is_empty()) {
        return own;
    }

    let (bold, italic) = own.as_ref().map(|f| (f.bold, f.italic)).unwrap_or_default();
    let name = style.face.clone().or(own.map(|f| f.name.clone())).unwrap_or_default();

    fonts.device(&name, bold || style.bold, italic || style.italic)
}

pub fn edit_letters(doc: &Document, edit: &EditText, fonts: &dyn Fonts) -> Vec<Letter> {
    let bounds = Bounds::from_swf(edit.bounds());
    let layout = edit.layout().cloned().unwrap_or_default();
    let left = layout.left_margin.to_pixels();
    let room = bounds.width() - 4.0 - left - layout.right_margin.to_pixels();
    let wraps = edit.is_word_wrap() && edit.is_multiline();
    let mut lines = vec![Line::new(layout.align)];
    for run in runs(doc, edit) {
        let font = match pick_font(fonts, &run.style) {
            Some(f) => f,
            None => continue,
        };
        let (ascent, descent, leading) = font.metrics();
        for ch in run.text.chars() {
            if ch == '\n' {
                lines.push(Line::new(run.style.align));
                continue;
            }

            let code = u16::try_from(ch as u32).unwrap_or(0xfffd);
            let idx = match font.index_of(code) {
                Some(i) => i,
                None => continue,
            };
            let step = font.advance(idx) * run.style.size;
            let overflow = wraps && lines.last().is_some_and(|l| l.width + step > room && !l.letters.is_empty());
            if overflow {
                let next = lines.last_mut().map(Line::split_at_space);
                lines.extend(next);
            }

            if let Some(line) = lines.last_mut() {
                line.align = run.style.align;
                line.ascent = line.ascent.max(ascent * run.style.size);
                line.descent = line.descent.max(descent * run.style.size);
                line.leading = leading * run.style.size;
                let at = letter_mat(run.style.size, font.em, line.width, 0.0);
                line.letters.push((Letter { font: font.id, glyph: idx, at, color: run.style.color }, ch == ' '));
                line.width += step;
            }
        }
    }

    let mut out = Vec::new();
    let mut y = bounds.y0 + 2.0;
    for line in lines {
        let slack = (room - line.width).max(0.0);
        let x = match line.align {
            TextAlign::Center => slack / 2.0,
            TextAlign::Right => slack,
            _ => 0.0,
        };
        y += line.ascent;
        let shift = Mat::shift(bounds.x0 + 2.0 + left + x, y);
        out.extend(line.letters.into_iter().map(|(l, _)| Letter { at: shift.then(&l.at), ..l }));
        y += line.descent + line.leading + layout.leading.to_pixels();
    }

    out
}
