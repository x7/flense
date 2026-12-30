use std::collections::BTreeMap;
use std::fmt::Write;

use base64::Engine;
use swf::{BlendMode, Color, FillStyle, Filter, Gradient, GradientSpread, LineCapStyle, LineJoinStyle, LineStyle};

use crate::bitmap::{self, Source};
use crate::document::{Document, Kind};
use crate::font::Fonts;
use crate::geom::{Bounds, Mat, Tint};
use crate::render::{Stage, bitmap_to_pixmap};
use crate::shape::{Ink, Seg};
use crate::timeline::Placed;

struct Svg<'a> {
    stage: &'a Stage,
    defs: String,
    seen: BTreeMap<String, String>,
    count: usize,
    level: u8,
}

fn hex(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn num(v: f64) -> String {
    let s = format!("{v:.4}");

    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn matrix(m: &Mat) -> String {
    format!("matrix({} {} {} {} {} {})", num(m.a), num(m.b), num(m.c), num(m.d), num(m.tx), num(m.ty))
}

pub fn path_data(segs: &[Seg], close: bool, k: f64) -> String {
    let mut out = String::new();
    let mut open = false;
    for s in segs {
        let _ = match *s {
            Seg::Move(x, y) => {
                if close && open {
                    out.push('Z');
                }

                open = true;

                write!(out, "M{} {}", num(x as f64 * k), num(y as f64 * k))
            }
            Seg::Line(x, y) => write!(out, "L{} {}", num(x as f64 * k), num(y as f64 * k)),
            Seg::Quad(cx, cy, x, y) => write!(out, "Q{} {} {} {}", num(cx as f64 * k), num(cy as f64 * k), num(x as f64 * k), num(y as f64 * k)),
        };
    }

    if close && open {
        out.push('Z');
    }

    out
}

fn attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

pub fn picture(doc: &Document, id: u16) -> Option<(&'static str, Vec<u8>)> {
    match bitmap::original(doc, doc.char_tag(id)?).ok()? {
        (Source::Jpeg, d) => Some(("jpeg", d)),
        (Source::Gif, d) => Some(("gif", d)),
        _ => Some(("png", bitmap_to_pixmap(&bitmap::decode(doc, id).ok()?)?.encode_png().ok()?)),
    }
}

impl Svg<'_> {
    fn define(&mut self, key: String, body: impl FnOnce(&mut Self, &str) -> String) -> String {
        if let Some(id) = self.seen.get(&key) {
            return id.clone();
        }

        self.count += 1;
        let id = format!("d{}", self.count);
        self.seen.insert(key, id.clone());
        let text = body(self, &id);
        self.defs.push_str(&text);

        id
    }

    fn gradient(&mut self, g: &Gradient, focal: Option<f64>) -> String {
        let key = format!("{g:?}{focal:?}");

        self.define(key, |_, id| {
            let spread = match g.spread {
                GradientSpread::Pad => "pad",
                GradientSpread::Reflect => "reflect",
                GradientSpread::Repeat => "repeat",
            };
            let (tag, place) = match focal {
                None => ("linearGradient", "x1=\"-819.2\" x2=\"819.2\"".to_string()),
                Some(f) => ("radialGradient", format!("cx=\"0\" cy=\"0\" r=\"819.2\" fx=\"{}\" fy=\"0\"", num(f * 819.2))),
            };
            let space = match g.interpolation {
                swf::GradientInterpolation::LinearRgb => " color-interpolation=\"linearRGB\"",
                _ => "",
            };
            let mut out = format!("<{tag} id=\"{id}\" gradientUnits=\"userSpaceOnUse\" {place} spreadMethod=\"{spread}\"{space} gradientTransform=\"{}\">", matrix(&Mat::from_swf(&g.matrix)));
            for r in &g.records {
                let _ = write!(out, "<stop offset=\"{}\" stop-color=\"{}\" stop-opacity=\"{}\"/>", num(r.ratio as f64 / 255.0), hex(r.color), num(r.color.a as f64 / 255.0));
            }

            let _ = writeln!(out, "</{tag}>");

            out
        })
    }

    fn image(&mut self, id: u16) -> Option<(String, u32, u32)> {
        let pix = self.stage.bitmap(id)?;
        let (w, h) = (pix.width(), pix.height());
        let name = self.define(format!("image {id}"), |s, name| {
            let (mime, data) = picture(&s.stage.doc, id).unwrap_or_default();

            format!("<image id=\"{name}\" width=\"{w}\" height=\"{h}\" href=\"data:image/{mime};base64,{}\"/>\n", base64::engine::general_purpose::STANDARD.encode(data))
        });

        Some((name, w, h))
    }

    fn paint(&mut self, style: &FillStyle, what: &str) -> String {
        let id = match style {
            FillStyle::Color(c) if c.a == 255 => return format!("{what}=\"{}\"", hex(*c)),
            FillStyle::Color(c) => return format!("{what}=\"{}\" {what}-opacity=\"{}\"", hex(*c), num(c.a as f64 / 255.0)),
            FillStyle::LinearGradient(g) => self.gradient(g, None),
            FillStyle::RadialGradient(g) => self.gradient(g, Some(0.0)),
            FillStyle::FocalGradient { gradient, focal_point } => self.gradient(gradient, Some(focal_point.to_f64())),
            FillStyle::Bitmap { id, matrix: m, is_smoothed, .. } => {
                let (img, w, h) = match self.image(*id) {
                    Some(i) => i,
                    None => return format!("{what}=\"none\""),
                };
                let at = Mat::from_swf(m).then(&Mat::scale(0.05, 0.05));
                let smooth = match is_smoothed {
                    true => "",
                    false => " style=\"image-rendering:pixelated\"",
                };

                self.define(format!("{style:?}"), |_, id| format!("<pattern id=\"{id}\" patternUnits=\"userSpaceOnUse\" width=\"{w}\" height=\"{h}\" patternTransform=\"{}\"><use href=\"#{img}\"{smooth}/></pattern>\n", matrix(&at)))
            }
        };

        format!("{what}=\"url(#{id})\"")
    }

    fn stroke(&mut self, l: &LineStyle) -> String {
        let cap = match l.start_cap() {
            LineCapStyle::Round => "round",
            LineCapStyle::None => "butt",
            LineCapStyle::Square => "square",
        };
        let join = match l.join_style() {
            LineJoinStyle::Round => "round".to_string(),
            LineJoinStyle::Bevel => "bevel".to_string(),
            LineJoinStyle::Miter(m) => format!("miter\" stroke-miterlimit=\"{}", num(m.to_f64())),
        };
        let fixed = match l.allow_scale_x() || l.allow_scale_y() {
            true => "",
            false => " vector-effect=\"non-scaling-stroke\"",
        };
        let width = l.width().to_pixels().max(0.05);

        format!("{} stroke-width=\"{}\" stroke-linecap=\"{cap}\" stroke-linejoin=\"{join}\"{fixed}", self.paint(l.fill_style(), "stroke"), num(width))
    }

    fn character(&mut self, id: u16, frame: usize, ratio: u16) -> String {
        let kind = match self.stage.doc.chars.get(&id) {
            Some(c) if self.level < 40 => c.kind,
            _ => return String::new(),
        };
        match kind {
            Kind::Shape | Kind::Morph => {
                let mut out = String::new();
                for o in self.stage.outlines(id, ratio) {
                    let rule = match o.nonzero {
                        true => "nonzero",
                        false => "evenodd",
                    };
                    let line = match &o.ink {
                        Ink::Fill(f) => format!("<path {} fill-rule=\"{rule}\" d=\"{}\"/>\n", self.paint(f, "fill"), path_data(&o.segs, true, 0.05)),
                        Ink::Stroke(l) => format!("<path fill=\"none\" {} d=\"{}\"/>\n", self.stroke(l), path_data(&o.segs, false, 0.05)),
                    };
                    out.push_str(&line);
                }

                out
            }
            Kind::Sprite => {
                let tl = self.stage.timeline(Some(id));
                let frame = frame % tl.frames.len().max(1);

                tl.frame(frame).map(|f| self.list(&f.placed, frame)).unwrap_or_default()
            }
            Kind::Button => self.list(&self.stage.button_list(id, frame.min(3)), 0),
            Kind::Text | Kind::EditText => self.letters(id),
            Kind::Image => self.image(id).map(|(n, ..)| format!("<use href=\"#{n}\"/>\n")).unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn letters(&mut self, id: u16) -> String {
        let mut out = String::new();
        for l in self.stage.letters(id).iter() {
            let font = match self.stage.font(l.font) {
                Some(f) => f,
                None => continue,
            };
            let segs = match font.glyphs.get(l.glyph) {
                Some(s) if !s.is_empty() => s,
                _ => continue,
            };
            let name = self.define(format!("glyph {} {}", l.font, l.glyph), |_, id| format!("<path id=\"{id}\" fill-rule=\"evenodd\" d=\"{}\"/>\n", path_data(segs, true, 0.05)));
            let _ = writeln!(out, "<use href=\"#{name}\" {} transform=\"{}\"/>", self.paint(&FillStyle::Color(l.color), "fill"), matrix(&l.at));
        }

        out
    }

    fn list(&mut self, list: &[std::sync::Arc<Placed>], frame: usize) -> String {
        let mut out = String::new();
        let mut open: Vec<u16> = Vec::new();
        self.level += 1;
        for p in list.iter().filter(|p| p.visible) {
            while open.last().is_some_and(|d| *d < p.depth) {
                open.pop();
                out.push_str("</g>\n");
            }

            let age = frame.saturating_sub(p.since);
            let inner = self.character(p.id, age, p.ratio);
            if let Some(until) = p.clip_depth {
                self.count += 1;
                let id = format!("m{}", self.count);
                let _ = writeln!(self.defs, "<mask id=\"{id}\" maskUnits=\"userSpaceOnUse\" x=\"-8192\" y=\"-8192\" width=\"16384\" height=\"16384\"><g transform=\"{}\" filter=\"url(#white)\">{inner}</g></mask>", matrix(&p.matrix));
                let _ = writeln!(out, "<g mask=\"url(#{id})\">");
                open.push(until);
                continue;
            }

            let _ = writeln!(out, "<g{} transform=\"{}\">\n{inner}</g>", self.effects(p), matrix(&p.matrix));
        }

        open.iter().for_each(|_| out.push_str("</g>\n"));
        self.level -= 1;

        out
    }

    fn effects(&mut self, p: &Placed) -> String {
        let mut out = String::new();
        if let Some(n) = &p.name {
            let _ = write!(out, " data-name=\"{}\"", attr(n));
        }

        let blend = match p.blend {
            BlendMode::Multiply => "multiply",
            BlendMode::Screen => "screen",
            BlendMode::Lighten => "lighten",
            BlendMode::Darken => "darken",
            BlendMode::Difference => "difference",
            BlendMode::Overlay => "overlay",
            BlendMode::HardLight => "hard-light",
            BlendMode::Add => "plus-lighter",
            _ => "",
        };
        if !blend.is_empty() {
            let _ = write!(out, " style=\"mix-blend-mode:{blend}\"");
        }

        let t = p.tint;
        let only_alpha = t.add == [0.0; 4] && t.mul[..3] == [1.0; 3];
        if only_alpha && t.mul[3] != 1.0 {
            let _ = write!(out, " opacity=\"{}\"", num(t.mul[3] as f64));
        }

        let mut steps = String::new();
        if !only_alpha {
            steps.push_str(&color_step(&t));
        }

        p.filters.iter().for_each(|f| steps.push_str(&filter_step(f)));
        if !steps.is_empty() {
            let id = self.define(steps.clone(), |_, id| format!("<filter id=\"{id}\" x=\"-50%\" y=\"-50%\" width=\"200%\" height=\"200%\" color-interpolation-filters=\"sRGB\">{steps}</filter>\n"));
            let _ = write!(out, " filter=\"url(#{id})\"");
        }

        out
    }
}

fn color_step(t: &Tint) -> String {
    let rows: Vec<String> = (0..4).map(|i| {
        let mut row = ["0".to_string(), "0".into(), "0".into(), "0".into(), num(t.add[i] as f64)];
        row[i] = num(t.mul[i] as f64);

        row.join(" ")
    }).collect();

    format!("<feColorMatrix type=\"matrix\" values=\"{}\"/>", rows.join(" "))
}

fn shadow(c: Color, alpha: f64, blur: (f64, f64), shift: (f64, f64), strength: f64) -> String {
    format!(
        "<feGaussianBlur in=\"SourceAlpha\" stdDeviation=\"{} {}\"/><feOffset dx=\"{}\" dy=\"{}\" result=\"s\"/><feFlood flood-color=\"{}\" flood-opacity=\"{}\"/><feComposite in2=\"s\" operator=\"arithmetic\" k1=\"{}\"/><feMerge><feMergeNode/><feMergeNode in=\"SourceGraphic\"/></feMerge>",
        num(blur.0 / 2.6), num(blur.1 / 2.6), num(shift.0), num(shift.1), hex(c), num(alpha), num(strength.max(0.01))
    )
}

fn filter_step(f: &Filter) -> String {
    match f {
        Filter::BlurFilter(b) => format!("<feGaussianBlur stdDeviation=\"{} {}\"/>", num(b.blur_x.to_f64() / 2.6), num(b.blur_y.to_f64() / 2.6)),
        Filter::GlowFilter(g) => shadow(g.color, g.color.a as f64 / 255.0, (g.blur_x.to_f64(), g.blur_y.to_f64()), (0.0, 0.0), g.strength.to_f64()),
        Filter::DropShadowFilter(d) => {
            let (a, dist) = (d.angle.to_f64(), d.distance.to_f64());

            shadow(d.color, d.color.a as f64 / 255.0, (d.blur_x.to_f64(), d.blur_y.to_f64()), (a.cos() * dist, a.sin() * dist), d.strength.to_f64())
        }
        Filter::ColorMatrixFilter(m) => {
            let list: Vec<String> = m.matrix.iter().enumerate().map(|(i, v)| match i % 5 {
                4 => num(*v as f64 / 255.0),
                _ => num(*v as f64),
            }).collect();

            format!("<feColorMatrix type=\"matrix\" values=\"{}\"/>", list.join(" "))
        }
        _ => String::new(),
    }
}

fn wrap(svg: Svg, body: String, view: Bounds) -> String {
    let (w, h) = (num(view.width()), num(view.height()));
    let white = match body.contains("mask=") || svg.defs.contains("#white") {
        true => "<filter id=\"white\"><feColorMatrix type=\"matrix\" values=\"0 0 0 0 1 0 0 0 0 1 0 0 0 0 1 0 0 0 1 0\"/></filter>\n",
        false => "",
    };

    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"{} {} {w} {h}\">\n<defs>\n{white}{}</defs>\n{body}</svg>\n", num(view.x0), num(view.y0), svg.defs)
}

pub fn render(stage: &Stage, id: u16, frame: usize) -> Option<String> {
    let view = stage.full_bounds(id);
    if view.is_empty() {
        return None;
    }

    let mut svg = Svg { stage, defs: String::new(), seen: BTreeMap::new(), count: 0, level: 0 };
    let ratio = (frame * 65535 / 63).min(65535) as u16;
    let body = svg.character(id, frame, ratio);

    Some(wrap(svg, body, view))
}

pub fn render_root(stage: &Stage, frame: usize) -> String {
    let view = Bounds::from_swf(&stage.doc.header.stage_size);
    let mut svg = Svg { stage, defs: String::new(), seen: BTreeMap::new(), count: 0, level: 0 };
    let back = stage.doc.background.map(|c| format!("<rect width=\"100%\" height=\"100%\" fill=\"{}\"/>\n", hex(c))).unwrap_or_default();
    let body = stage.timeline(None).frame(frame).map(|f| svg.list(&f.placed, frame)).unwrap_or_default();

    wrap(svg, back + &body, view)
}
