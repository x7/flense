use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::Arc;

use anyhow::Result;
use parking_lot::Mutex;
use rayon::prelude::*;
use swf::{AudioCompression, BlendMode, Color, DefineMorphShape, EditText, FillStyle, Filter, Gradient, GradientSpread, LineCapStyle, LineJoinStyle, LineStyle, ShapeRecord, Tag, TextAlign};

use super::sound;
use crate::bitmap::{self, Source};
use crate::document::{Document, Kind};
use crate::font::{self, Fonts};
use crate::geom::{Mat, Tint};
use crate::render::Stage;
use crate::script::index::{Script, Scripts, Spot};
use crate::timeline::{Frame, Placed, Timeline};

const NS: &str = "xmlns=\"http://ns.adobe.com/xfl/2008/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";
const MORPH_STEPS: usize = 64;

pub struct Package {
    pub files: Vec<(String, Vec<u8>)>,
    pub classes: Vec<(String, String)>,
    pub notes: Vec<String>,
}

struct Writer<'a> {
    stage: &'a Stage,
    doc: &'a Document,
    names: BTreeMap<u16, String>,
    actions: HashMap<(Option<u16>, usize), Vec<&'a Script>>,
    scripts: &'a Scripts,
    notes: Mutex<Vec<String>>,
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#xD;"),
            '\n' | '\t' => out.push(c),
            c if (c as u32) < 32 => {}
            c => out.push(c),
        }
    }

    out
}

fn hex(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn alpha(c: Color) -> String {
    match c.a {
        255 => String::new(),
        a => format!(" alpha=\"{}\"", a as f64 / 255.0),
    }
}

fn matrix(m: &Mat) -> String {
    let mut out = String::from("<matrix><Matrix");
    for (n, v, skip) in [("a", m.a, 1.0), ("b", m.b, 0.0), ("c", m.c, 0.0), ("d", m.d, 1.0), ("tx", m.tx, 0.0), ("ty", m.ty, 0.0)] {
        if v != skip {
            let _ = write!(out, " {n}=\"{v}\"");
        }
    }

    out + "/></matrix>"
}

fn gradient(g: &Gradient, focal: Option<f64>) -> String {
    let tag = match focal {
        None => "LinearGradient",
        Some(_) => "RadialGradient",
    };
    let mut head = match focal {
        Some(f) if f != 0.0 => format!(" focalPointRatio=\"{f}\""),
        _ => String::new(),
    };
    head.push_str(match g.spread {
        GradientSpread::Pad => "",
        GradientSpread::Reflect => " spreadMethod=\"reflect\"",
        GradientSpread::Repeat => " spreadMethod=\"repeat\"",
    });
    if g.interpolation == swf::GradientInterpolation::LinearRgb {
        head.push_str(" interpolationMethod=\"linearRGB\"");
    }

    let stops: String = g.records.iter().map(|r| format!("<GradientEntry color=\"{}\"{} ratio=\"{}\"/>", hex(r.color), alpha(r.color), r.ratio as f64 / 255.0)).collect();

    format!("<{tag}{head}>{}{stops}</{tag}>", matrix(&Mat::from_swf(&g.matrix)))
}

fn edge_point(x: i32, y: i32) -> String {
    format!("{x} {y}")
}

#[derive(Default)]
struct Edges {
    out: String,
    cur: String,
    style: (u32, u32, u32),
    at: (i32, i32),
    dirty: bool,
}

impl Edges {
    fn close(&mut self) {
        if !self.cur.is_empty() {
            let (f0, f1, l) = self.style;
            let _ = write!(self.out, "<Edge fillStyle0=\"{f0}\" fillStyle1=\"{f1}\" strokeStyle=\"{l}\" edges=\"{}\"/>", self.cur);
            self.cur.clear();
        }

        self.dirty = true;
    }

    fn seg(&mut self, ctrl: Option<(i32, i32)>, to: (i32, i32)) {
        if std::mem::take(&mut self.dirty) {
            let _ = write!(self.cur, "!{}", edge_point(self.at.0, self.at.1));
        }

        let _ = match ctrl {
            Some(c) => write!(self.cur, "[{} {}", edge_point(c.0, c.1), edge_point(to.0, to.1)),
            None => write!(self.cur, "|{}", edge_point(to.0, to.1)),
        };
        self.at = to;
    }
}

impl Writer<'_> {
    fn item(&self, id: u16) -> &str {
        self.names.get(&id).map(String::as_str).unwrap_or("missing")
    }

    fn note(&self, s: impl Into<String>) {
        let s = s.into();
        let mut list = self.notes.lock();
        if !list.contains(&s) {
            list.push(s);
        }
    }

    fn fill(&self, style: &FillStyle) -> String {
        match style {
            FillStyle::Color(c) => format!("<SolidColor color=\"{}\"{}/>", hex(*c), alpha(*c)),
            FillStyle::LinearGradient(g) => gradient(g, None),
            FillStyle::RadialGradient(g) => gradient(g, Some(0.0)),
            FillStyle::FocalGradient { gradient: g, focal_point } => gradient(g, Some(focal_point.to_f64())),
            FillStyle::Bitmap { id, .. } if !self.names.contains_key(id) => "<SolidColor color=\"#ffffff\" alpha=\"0\"/>".into(),
            FillStyle::Bitmap { id, matrix: m, is_smoothed, is_repeating } => {
                let clipped = match is_repeating {
                    true => "",
                    false => " bitmapIsClipped=\"true\"",
                };
                let smooth = match is_smoothed {
                    true => "",
                    false => " bitmapIsSmoothed=\"false\"",
                };

                format!("<BitmapFill bitmapPath=\"{}\"{clipped}{smooth}>{}</BitmapFill>", escape(self.item(*id)), matrix(&Mat::from_swf(m)))
            }
        }
    }

    fn stroke(&self, l: &LineStyle) -> String {
        let mode = match (l.allow_scale_x(), l.allow_scale_y()) {
            (true, true) => "normal",
            (true, false) => "horizontal",
            (false, true) => "vertical",
            (false, false) => "none",
        };
        let caps = match l.start_cap() {
            LineCapStyle::Round => "",
            LineCapStyle::None => " caps=\"none\"",
            LineCapStyle::Square => " caps=\"square\"",
        };
        let joints = match l.join_style() {
            LineJoinStyle::Round => String::new(),
            LineJoinStyle::Bevel => " joints=\"bevel\"".into(),
            LineJoinStyle::Miter(m) => format!(" joints=\"miter\" miterLimit=\"{}\"", m.to_f64()),
        };
        let hint = match l.is_pixel_hinted() {
            true => " pixelHinting=\"true\"",
            false => "",
        };

        format!("<SolidStroke weight=\"{}\" scaleMode=\"{mode}\"{caps}{joints}{hint}><fill>{}</fill></SolidStroke>", l.width().to_pixels(), self.fill(l.fill_style()))
    }

    fn styles(&self, fills: &[FillStyle], lines: &[LineStyle]) -> String {
        let mut out = String::from("<fills>");
        for (i, f) in fills.iter().enumerate() {
            let _ = write!(out, "<FillStyle index=\"{}\">{}</FillStyle>", i + 1, self.fill(f));
        }

        out.push_str("</fills><strokes>");
        for (i, l) in lines.iter().enumerate() {
            let _ = write!(out, "<StrokeStyle index=\"{}\">{}</StrokeStyle>", i + 1, self.stroke(l));
        }

        out + "</strokes>"
    }

    fn shape(&self, fills: &[FillStyle], lines: &[LineStyle], records: &[ShapeRecord]) -> String {
        let mut out = String::new();
        let mut styles = self.styles(fills, lines);
        let mut e = Edges { dirty: true, ..Default::default() };
        let mut flush = |e: &mut Edges, styles: &str| {
            e.close();
            if !e.out.is_empty() {
                let _ = write!(out, "<DOMShape isFloating=\"true\">{styles}<edges>{}</edges></DOMShape>", std::mem::take(&mut e.out));
            }
        };
        for r in records {
            match r {
                ShapeRecord::StyleChange(sc) => {
                    e.close();
                    if let Some(s) = &sc.new_styles {
                        flush(&mut e, &styles);
                        styles = self.styles(&s.fill_styles, &s.line_styles);
                        e.style = (0, 0, 0);
                    }

                    e.at = sc.move_to.map(|p| (p.x.get(), p.y.get())).unwrap_or(e.at);
                    e.style = (sc.fill_style_0.unwrap_or(e.style.0), sc.fill_style_1.unwrap_or(e.style.1), sc.line_style.unwrap_or(e.style.2));
                }
                ShapeRecord::StraightEdge { delta } => {
                    let to = (e.at.0 + delta.dx.get(), e.at.1 + delta.dy.get());
                    e.seg(None, to);
                }
                ShapeRecord::CurvedEdge { control_delta, anchor_delta } => {
                    let c = (e.at.0 + control_delta.dx.get(), e.at.1 + control_delta.dy.get());
                    e.seg(Some(c), (c.0 + anchor_delta.dx.get(), c.1 + anchor_delta.dy.get()));
                }
            }
        }

        flush(&mut e, &styles);

        out
    }

    fn color(&self, t: &Tint) -> String {
        if *t == Tint::NONE {
            return String::new();
        }

        let mut out = String::from("<color><Color");
        for (i, n) in ["red", "green", "blue", "alpha"].iter().enumerate() {
            if t.mul[i] != 1.0 {
                let _ = write!(out, " {n}Multiplier=\"{}\"", t.mul[i]);
            }

            if t.add[i] != 0.0 {
                let _ = write!(out, " {n}Offset=\"{}\"", (t.add[i] * 255.0).round());
            }
        }

        out + "/></color>"
    }

    fn filter(&self, f: &Filter) -> String {
        let deg = |v: swf::Fixed16| v.to_f64().to_degrees();
        let on = |n: &str, b: bool| match b {
            true => format!(" {n}=\"true\""),
            false => String::new(),
        };
        match f {
            Filter::BlurFilter(b) => format!("<BlurFilter blurX=\"{}\" blurY=\"{}\" quality=\"{}\"/>", b.blur_x.to_f64(), b.blur_y.to_f64(), b.num_passes()),
            Filter::GlowFilter(g) => format!(
                "<GlowFilter blurX=\"{}\" blurY=\"{}\" color=\"{}\"{} strength=\"{}\" quality=\"{}\"{}{}/>",
                g.blur_x.to_f64(), g.blur_y.to_f64(), hex(g.color), alpha(g.color), g.strength.to_f64(), g.num_passes(), on("inner", g.is_inner()), on("knockout", g.is_knockout())
            ),
            Filter::DropShadowFilter(d) => format!(
                "<DropShadowFilter angle=\"{}\" distance=\"{}\" blurX=\"{}\" blurY=\"{}\" color=\"{}\"{} strength=\"{}\" quality=\"{}\"{}{}{}/>",
                deg(d.angle), d.distance.to_f64(), d.blur_x.to_f64(), d.blur_y.to_f64(), hex(d.color), alpha(d.color), d.strength.to_f64(), d.num_passes(), on("inner", d.is_inner()), on("knockout", d.is_knockout()), on("hideObject", d.hide_object())
            ),
            Filter::BevelFilter(b) => {
                let kind = match (b.is_on_top(), b.is_inner()) {
                    (true, _) => "full",
                    (_, true) => "inner",
                    _ => "outer",
                };
                let soft = |n: &str, c: Color| match c.a {
                    255 => String::new(),
                    a => format!(" {n}Alpha=\"{}\"", a as f64 / 255.0),
                };

                format!(
                    "<BevelFilter angle=\"{}\" distance=\"{}\" blurX=\"{}\" blurY=\"{}\" highlightColor=\"{}\"{} shadowColor=\"{}\"{} strength=\"{}\" quality=\"{}\" type=\"{kind}\"{}/>",
                    deg(b.angle), b.distance.to_f64(), b.blur_x.to_f64(), b.blur_y.to_f64(), hex(b.highlight_color), soft("highlight", b.highlight_color), hex(b.shadow_color), soft("shadow", b.shadow_color), b.strength.to_f64(), b.num_passes(), on("knockout", b.is_knockout())
                )
            }
            Filter::GradientGlowFilter(g) | Filter::GradientBevelFilter(g) => {
                let tag = match f {
                    Filter::GradientGlowFilter(_) => "GradientGlowFilter",
                    _ => "GradientBevelFilter",
                };
                let kind = match (g.is_on_top(), g.is_inner()) {
                    (true, _) => "full",
                    (_, true) => "inner",
                    _ => "outer",
                };
                let stops: String = g.colors.iter().map(|r| format!("<GradientEntry color=\"{}\"{} ratio=\"{}\"/>", hex(r.color), alpha(r.color), r.ratio as f64 / 255.0)).collect();

                format!(
                    "<{tag} angle=\"{}\" distance=\"{}\" blurX=\"{}\" blurY=\"{}\" strength=\"{}\" quality=\"{}\" type=\"{kind}\"{}>{stops}</{tag}>",
                    deg(g.angle), g.distance.to_f64(), g.blur_x.to_f64(), g.blur_y.to_f64(), g.strength.to_f64(), g.num_passes(), on("knockout", g.is_knockout())
                )
            }
            Filter::ColorMatrixFilter(m) => {
                self.note("Colour matrix filters have no exact FLA form and were kept as brightness/contrast/saturation/hue.");
                let (b, c, s, h) = adjust(&m.matrix);

                format!("<AdjustColorFilter brightness=\"{b}\" contrast=\"{c}\" saturation=\"{s}\" hue=\"{h}\"/>")
            }
            Filter::ConvolutionFilter(_) => {
                self.note("Convolution filters can't be stored in a FLA and were dropped.");

                String::new()
            }
        }
    }

    fn extras(&self, p: &Placed) -> String {
        let mut out = self.color(&p.tint);
        if !p.filters.is_empty() {
            out.push_str("<filters>");
            p.filters.iter().for_each(|f| out.push_str(&self.filter(f)));
            out.push_str("</filters>");
        }

        out
    }

    fn clip_script(&self, owner: Option<u16>, p: &Placed) -> String {
        let list = match self.actions.get(&(owner, p.tag)) {
            Some(l) => l,
            None => return String::new(),
        };
        let code: String = list.iter().filter_map(|s| self.scripts.source(self.doc, s).ok()).collect();

        actionscript(&code)
    }

    fn instance(&self, owner: Option<u16>, p: &Placed) -> String {
        let kind = match self.doc.chars.get(&p.id) {
            Some(c) => c.kind,
            None => return String::new(),
        };
        let name = p.name.as_ref().map(|n| format!(" name=\"{}\"", escape(n))).unwrap_or_default();
        if kind == Kind::EditText {
            return match self.doc.parse_char(p.id) {
                Some(Tag::DefineEditText(t)) => self.field(&t, &p.matrix, &name, &self.extras(p)),
                _ => String::new(),
            };
        }

        if !self.names.contains_key(&p.id) {
            return String::new();
        }

        let blend = match p.blend {
            BlendMode::Normal => "",
            BlendMode::Layer => " blendMode=\"layer\"",
            BlendMode::Multiply => " blendMode=\"multiply\"",
            BlendMode::Screen => " blendMode=\"screen\"",
            BlendMode::Lighten => " blendMode=\"lighten\"",
            BlendMode::Darken => " blendMode=\"darken\"",
            BlendMode::Difference => " blendMode=\"difference\"",
            BlendMode::Add => " blendMode=\"add\"",
            BlendMode::Subtract => " blendMode=\"subtract\"",
            BlendMode::Invert => " blendMode=\"invert\"",
            BlendMode::Alpha => " blendMode=\"alpha\"",
            BlendMode::Erase => " blendMode=\"erase\"",
            BlendMode::Overlay => " blendMode=\"overlay\"",
            BlendMode::HardLight => " blendMode=\"hardlight\"",
        };
        let hidden = match p.visible {
            true => "",
            false => " isVisible=\"false\"",
        };
        let (tag, role) = match kind {
            Kind::Shape | Kind::Text => ("DOMSymbolInstance", " symbolType=\"graphic\" loop=\"loop\"".to_string()),
            Kind::Morph => ("DOMSymbolInstance", format!(" symbolType=\"graphic\" loop=\"single frame\" firstFrame=\"{}\"", (p.ratio as usize * (MORPH_STEPS - 1) + 32767) / 65535)),
            Kind::Button => ("DOMSymbolInstance", " symbolType=\"button\"".to_string()),
            Kind::Image => ("DOMBitmapInstance", String::new()),
            Kind::Video => ("DOMVideoInstance", String::new()),
            _ => ("DOMSymbolInstance", String::new()),
        };

        format!(
            "<{tag} libraryItemName=\"{}\"{name}{role}{blend}{hidden}>{}<transformationPoint><Point/></transformationPoint>{}{}</{tag}>",
            escape(self.item(p.id)), matrix(&p.matrix), self.extras(p), self.clip_script(owner, p)
        )
    }

    fn run_attrs(&self, s: &font::Style, face: &str) -> String {
        let align = match s.align {
            TextAlign::Left => "left",
            TextAlign::Right => "right",
            TextAlign::Center => "center",
            TextAlign::Justify => "justify",
        };

        format!("<textAttrs><DOMTextAttrs alignment=\"{align}\" aliasText=\"false\" size=\"{}\" bitmapSize=\"{}\" face=\"{}\" fillColor=\"{}\"{}/></textAttrs>", s.size, (s.size * 20.0).round(), escape(face), hex(s.color), alpha(s.color))
    }

    fn face(&self, id: Option<u16>, name: Option<&str>) -> String {
        let data = id.and_then(|i| self.stage.font(i));
        let (n, bold, italic) = match &data {
            Some(f) => (f.name.clone(), f.bold, f.italic),
            None => (name.unwrap_or("_sans").to_string(), false, false),
        };
        let tail = match (bold, italic) {
            (true, true) => "-BoldItalic",
            (true, false) => "-Bold",
            (false, true) => "-Italic",
            _ => "",
        };

        match n.starts_with('_') || n.is_empty() {
            true => n,
            false => n.replace(' ', "") + tail,
        }
    }

    fn field(&self, t: &EditText, at: &Mat, name: &str, extras: &str) -> String {
        let b = t.bounds();
        let tag = match t.is_read_only() {
            true => "DOMDynamicText",
            false => "DOMInputText",
        };
        let mut head = format!("<{tag}{name} width=\"{}\" height=\"{}\"", (b.x_max - b.x_min).to_pixels() - 4.0, (b.y_max - b.y_min).to_pixels() - 4.0);
        let line = match (t.is_password(), t.is_multiline(), t.is_word_wrap()) {
            (true, ..) => " lineType=\"password\"",
            (_, true, true) => " lineType=\"multiline\"",
            (_, true, false) => " lineType=\"multiline no wrap\"",
            _ => "",
        };
        head.push_str(line);
        if t.has_border() {
            head.push_str(" border=\"true\"");
        }

        if !t.is_selectable() {
            head.push_str(" isSelectable=\"false\"");
        }

        if t.is_html() {
            head.push_str(" renderAsHTML=\"true\"");
        }

        if let Some(n) = t.max_length() {
            let _ = write!(head, " maxCharacters=\"{n}\"");
        }

        let var = self.doc.text(t.variable_name());
        if !var.is_empty() {
            let _ = write!(head, " variableName=\"{}\"", escape(&var));
        }

        let shift = at.then(&Mat::shift(b.x_min.to_pixels() + 2.0, b.y_min.to_pixels() + 2.0));
        let runs: String = font::runs(self.doc, t).iter().map(|r| {
            let face = self.face(r.style.font, r.style.face.as_deref());

            format!("<DOMTextRun><characters>{}</characters>{}</DOMTextRun>", escape(&r.text), self.run_attrs(&r.style, &face))
        }).collect();

        format!("{head}>{}<textRuns>{runs}</textRuns>{extras}</{tag}>", matrix(&shift))
    }

    fn label(&self, id: u16) -> String {
        let t = match self.doc.parse_char(id) {
            Some(Tag::DefineText(t) | Tag::DefineText2(t)) => t,
            _ => return String::new(),
        };
        let base = Mat::from_swf(&t.matrix);
        let mut out = String::new();
        let (mut font, mut size, mut color) = (0, 12.0, Color::BLACK);
        let (mut x, mut y) = (0.0, 0.0);
        for r in &t.records {
            font = r.font_id.unwrap_or(font);
            size = r.height.map(|h| h.to_pixels()).unwrap_or(size);
            color = r.color.unwrap_or(color);
            x = r.x_offset.map(|v| v.to_pixels()).unwrap_or(x);
            y = r.y_offset.map(|v| v.to_pixels()).unwrap_or(y);
            let data = self.stage.font(font);
            let text: String = r.glyphs.iter().filter_map(|g| data.as_ref()?.codes.get(g.index as usize).copied()).filter_map(|c| char::from_u32(c as u32)).collect();
            let wide: f64 = r.glyphs.iter().map(|g| g.advance as f64 / 20.0).sum();
            let up = data.as_ref().filter(|f| f.has_layout).map(|f| f.ascent / f.em).unwrap_or(0.9) * size;
            if !text.trim().is_empty() {
                let style = font::Style { font: Some(font), face: None, size, color, bold: false, italic: false, align: TextAlign::Left };
                let _ = write!(
                    out,
                    "<DOMStaticText width=\"{wide}\" height=\"{}\" isSelectable=\"false\">{}<textRuns><DOMTextRun><characters>{}</characters>{}</DOMTextRun></textRuns></DOMStaticText>",
                    size * 1.2, matrix(&base.then(&Mat::shift(x, y - up))), escape(&text), self.run_attrs(&style, &self.face(Some(font), None))
                );
            }

            x += wide;
        }

        out
    }
}

fn adjust(m: &[f32; 20]) -> (f64, f64, f64, f64) {
    let row = |r: usize| m[r * 5] as f64 + m[r * 5 + 1] as f64 + m[r * 5 + 2] as f64;
    let gain = (row(0) + row(1) + row(2)) / 3.0;
    let shift = (m[4] + m[9] + m[14]) as f64 / 3.0;
    let diag = (m[0] + m[6] + m[12]) as f64 / 3.0;
    let sat = ((diag / gain.max(0.01) - 1.0 / 3.0) * 1.5).clamp(0.0, 3.0);
    let contrast = ((gain - 1.0) * 100.0).clamp(-100.0, 100.0);
    let bright = (shift + (gain - 1.0) * 63.5).clamp(-100.0, 100.0);

    (bright.round(), contrast.round(), ((sat - 1.0) * 100.0).clamp(-100.0, 100.0).round(), 0.0)
}

fn actionscript(code: &str) -> String {
    match code.trim().is_empty() {
        true => String::new(),
        false => format!("<Actionscript><script><![CDATA[{}]]></script></Actionscript>", code.replace("]]>", "]]]]><![CDATA[>")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Row {
    anchor: u16,
    child: bool,
    depth: u16,
    mask: bool,
}

struct Key {
    from: usize,
    len: usize,
    placed: Option<Arc<Placed>>,
}

fn rows(tl: &Timeline) -> Vec<(Row, Vec<Key>)> {
    let mut out: BTreeMap<Row, Vec<Key>> = BTreeMap::new();
    for (i, f) in tl.frames.iter().enumerate() {
        let mut clips: Vec<(u16, u16)> = Vec::new();
        for p in &f.placed {
            clips.retain(|(_, until)| *until >= p.depth);
            let row = match (p.clip_depth, clips.first()) {
                (Some(until), _) if until > p.depth => {
                    clips.push((p.depth, until));

                    Row { anchor: p.depth, child: false, depth: p.depth, mask: true }
                }
                (_, Some((anchor, _))) => Row { anchor: *anchor, child: true, depth: p.depth, mask: false },
                _ => Row { anchor: p.depth, child: false, depth: p.depth, mask: false },
            };
            push_key(out.entry(row).or_default(), i, p);
        }
    }

    let mut list: Vec<(Row, Vec<Key>)> = out.into_iter().collect();
    list.sort_by_key(|(r, _)| (std::cmp::Reverse(r.anchor), r.child, r.mask, std::cmp::Reverse(r.depth)));

    list
}

fn push_key(keys: &mut Vec<Key>, at: usize, p: &Arc<Placed>) {
    let next = keys.last().map(|k| k.from + k.len).unwrap_or(0);
    if let Some(k) = keys.last_mut()
        && next == at
        && k.placed.as_ref().is_some_and(|o| Arc::ptr_eq(o, p))
    {
        k.len += 1;
        return;
    }

    if at > next {
        keys.push(Key { from: next, len: at - next, placed: None });
    }

    keys.push(Key { from: at, len: 1, placed: Some(p.clone()) });
}

const COLORS: [&str; 8] = ["#4fa8ff", "#ff6f61", "#58b368", "#c77dff", "#f4a259", "#3dccc7", "#e05297", "#8d99ae"];

fn frame_xml(from: usize, len: usize, attrs: &str, inner: &str) -> String {
    let dur = match len {
        1 => String::new(),
        n => format!(" duration=\"{n}\""),
    };

    format!("<DOMFrame index=\"{from}\"{dur}{attrs} keyMode=\"9728\">{inner}</DOMFrame>\n")
}

impl Writer<'_> {
    fn layers(&self, owner: Option<u16>, tl: &Timeline) -> String {
        let mut out = self.script_layer(owner, tl);
        let mut at = !out.is_empty() as usize;
        at += self.sound_layers(tl, &mut out);
        let list = rows(tl);
        let mut masks: HashMap<u16, usize> = HashMap::new();
        for (row, keys) in &list {
            let mut head = format!("<DOMLayer name=\"Layer {}\" color=\"{}\"", row.depth, COLORS[row.depth as usize % COLORS.len()]);
            if row.mask {
                masks.insert(row.anchor, at);
                head.push_str(" layerType=\"mask\" locked=\"true\"");
            }

            if let Some(up) = masks.get(&row.anchor).filter(|_| row.child) {
                let _ = write!(head, " parentLayerIndex=\"{up}\" locked=\"true\"");
            }

            let _ = write!(out, "{head}><frames>\n");
            for k in keys {
                let inner = k.placed.as_ref().map(|p| self.instance(owner, p)).unwrap_or_default();
                out.push_str(&frame_xml(k.from, k.len, "", &format!("<elements>{inner}</elements>")));
            }

            let end = keys.last().map(|k| k.from + k.len).unwrap_or(0);
            if end < tl.frames.len() {
                out.push_str(&frame_xml(end, tl.frames.len() - end, "", "<elements/>"));
            }

            out.push_str("</frames></DOMLayer>\n");
            at += 1;
        }

        out
    }

    fn script_layer(&self, owner: Option<u16>, tl: &Timeline) -> String {
        let busy = |f: &Frame| f.label.is_some() || !f.scripts.is_empty();
        if !tl.frames.iter().any(busy) && !(owner.is_none() && tl.frames.is_empty()) {
            return String::new();
        }

        let mut out = format!("<DOMLayer name=\"Scripts\" color=\"{}\"><frames>\n", COLORS[0]);
        let mut i = 0;
        while i < tl.frames.len() {
            let f = &tl.frames[i];
            let len = 1 + tl.frames[i + 1..].iter().take_while(|f| !busy(f)).count();
            let attrs = f.label.as_ref().map(|l| format!(" name=\"{}\" labelType=\"name\"", escape(l))).unwrap_or_default();
            let code: String = f.scripts.iter().filter_map(|t| self.actions.get(&(owner, *t))).flatten().filter_map(|s| self.scripts.source(self.doc, s).ok()).collect();
            out.push_str(&frame_xml(i, len, &attrs, &format!("{}<elements/>", actionscript(&code))));
            i += len;
        }

        out + "</frames></DOMLayer>\n"
    }

    fn sound_layers(&self, tl: &Timeline, out: &mut String) -> usize {
        let hits: Vec<(usize, u16)> = tl.frames.iter().enumerate().flat_map(|(i, f)| f.sounds.iter().map(move |s| (i, *s))).filter(|(_, s)| self.names.contains_key(s)).collect();
        let deep = tl.frames.iter().map(|f| f.sounds.len()).max().unwrap_or(0);
        let mut made = 0;
        for lane in 0..deep {
            let mut own: Vec<(usize, u16)> = Vec::new();
            for (i, f) in tl.frames.iter().enumerate() {
                own.extend(f.sounds.get(lane).filter(|s| hits.contains(&(i, **s))).map(|s| (i, *s)));
            }

            let first = match own.first() {
                Some((i, _)) => *i,
                None => continue,
            };
            let _ = write!(out, "<DOMLayer name=\"Sound {}\" color=\"{}\"><frames>\n", lane + 1, COLORS[(lane + 1) % COLORS.len()]);
            if first > 0 {
                out.push_str(&frame_xml(0, first, "", "<elements/>"));
            }

            for (k, (i, s)) in own.iter().enumerate() {
                let end = own.get(k + 1).map(|(n, _)| *n).unwrap_or(tl.frames.len());
                out.push_str(&frame_xml(*i, end - i, &format!(" soundName=\"{}\"", escape(self.item(*s))), "<elements/>"));
            }

            out.push_str("</frames></DOMLayer>\n");
            made += 1;
        }

        made
    }

    fn one_layer(&self, inner: &str) -> String {
        format!("<DOMLayer name=\"Layer 1\" color=\"{}\"><frames>\n{}</frames></DOMLayer>\n", COLORS[0], frame_xml(0, 1, "", &format!("<elements>{inner}</elements>")))
    }

    fn button_layers(&self, id: u16) -> String {
        let states: Vec<Vec<Arc<Placed>>> = (0..4).map(|s| self.stage.button_list(id, s)).collect();
        let mut depths: Vec<u16> = states.iter().flatten().map(|p| p.depth).collect();
        depths.sort();
        depths.dedup();
        let mut out = String::new();
        for d in depths.iter().rev() {
            let _ = write!(out, "<DOMLayer name=\"Layer {d}\" color=\"{}\"><frames>\n", COLORS[*d as usize % COLORS.len()]);
            for (i, s) in states.iter().enumerate() {
                let inner: String = s.iter().filter(|p| p.depth == *d).map(|p| self.instance(Some(id), p)).collect();
                out.push_str(&frame_xml(i, 1, "", &format!("<elements>{inner}</elements>")));
            }

            out.push_str("</frames></DOMLayer>\n");
        }

        out
    }

    fn morph_layers(&self, m: &DefineMorphShape) -> String {
        let mut out = format!("<DOMLayer name=\"Layer 1\" color=\"{}\"><frames>\n", COLORS[0]);
        for i in 0..MORPH_STEPS {
            let ratio = (i * 65535 / (MORPH_STEPS - 1)) as u16;
            let (fills, lines, records) = crate::shape::morph_records(m, ratio);
            out.push_str(&frame_xml(i, 1, "", &format!("<elements>{}</elements>", self.shape(&fills, &lines, &records))));
        }

        out + "</frames></DOMLayer>\n"
    }

    fn symbol(&self, id: u16) -> Option<String> {
        let kind = self.doc.chars[&id].kind;
        let (role, layers) = match kind {
            Kind::Shape => match self.doc.parse_char(id)? {
                Tag::DefineShape(s) => (" symbolType=\"graphic\"", self.one_layer(&self.shape(&s.styles.fill_styles, &s.styles.line_styles, &s.shape))),
                _ => return None,
            },
            Kind::Morph => match self.doc.parse_char(id)? {
                Tag::DefineMorphShape(m) => (" symbolType=\"graphic\"", self.morph_layers(&m)),
                _ => return None,
            },
            Kind::Text => (" symbolType=\"graphic\"", self.one_layer(&self.label(id))),
            Kind::Button => (" symbolType=\"button\"", self.button_layers(id)),
            Kind::Sprite => ("", self.layers(Some(id), &self.stage.timeline(Some(id)))),
            _ => return None,
        };
        let name = escape(self.item(id));

        Some(format!(
            "<DOMSymbolItem {NS} name=\"{name}\" itemID=\"{}\" lastModified=\"1\"{role}{}{}><timeline><DOMTimeline name=\"{name}\"><layers>\n{layers}</layers></DOMTimeline></timeline></DOMSymbolItem>\n",
            item_id(id), self.linkage(id), self.scale_grid(id)
        ))
    }

    fn scale_grid(&self, id: u16) -> String {
        let hit = self.doc.tags.iter().filter(|t| t.kind() == Some(swf::TagCode::DefineScalingGrid) && t.lead_id() == Some(id)).find_map(|t| t.parse(self.doc.version()).ok());

        match hit {
            Some(Tag::DefineScalingGrid { splitter_rect: r, .. }) => format!(" scaleGridLeft=\"{}\" scaleGridRight=\"{}\" scaleGridTop=\"{}\" scaleGridBottom=\"{}\"", r.x_min.to_pixels(), r.x_max.to_pixels(), r.y_min.to_pixels(), r.y_max.to_pixels()),
            _ => String::new(),
        }
    }

    fn linkage(&self, id: u16) -> String {
        let n = match self.doc.names.get(&id) {
            Some(n) => escape(n),
            None => return String::new(),
        };

        match self.doc.as3 {
            true => format!(" linkageExportForAS=\"true\" linkageClassName=\"{n}\""),
            false => format!(" linkageExportForAS=\"true\" linkageIdentifier=\"{n}\""),
        }
    }
}

fn item_id(id: u16) -> String {
    format!("5f1e0000-{id:08x}")
}

fn bitmap_dat(b: &bitmap::Bitmap) -> Result<Vec<u8>> {
    let mut raw = Vec::with_capacity(b.rgba.len());
    for p in b.rgba.chunks_exact(4) {
        let mul = |v: u8| (v as u16 * p[3] as u16 / 255) as u8;
        raw.extend([p[3], mul(p[0]), mul(p[1]), mul(p[2])]);
    }

    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw)?;
    let packed = z.finish()?;
    let mut out = vec![3, 5];
    for v in [(b.width * 4) as u16, b.width as u16, b.height as u16] {
        out.extend(v.to_le_bytes());
    }

    for v in [0, b.width * 20, 0, b.height * 20] {
        out.extend(v.to_le_bytes());
    }

    out.extend([1, 1]);
    for c in packed.chunks(2048) {
        out.extend((c.len() as u16).to_le_bytes());
        out.extend(c);
    }

    out.extend([0, 0]);

    Ok(out)
}

struct Media {
    tag: String,
    files: Vec<(String, Vec<u8>)>,
}

impl Writer<'_> {
    fn image(&self, id: u16) -> Result<Media> {
        let tag = self.doc.char_tag(id).ok_or_else(|| anyhow::anyhow!("no tag"))?;
        let (kind, data) = bitmap::original(self.doc, tag)?;
        let pic = bitmap::decode(self.doc, id)?;
        let solid = pic.rgba.chunks_exact(4).all(|p| p[3] == 255);
        let jpeg = matches!(kind, Source::Jpeg) && solid;
        let name = self.item(id);
        let dat = format!("M {id} 1.dat");
        let (file, raw, how) = match jpeg {
            true => (data.clone(), data, " isJPEG=\"true\""),
            false => (png(&pic)?, bitmap_dat(&pic)?, " useImportedJPEGData=\"false\" compressionType=\"lossless\" originalCompressionType=\"lossless\""),
        };
        let text = format!(
            "<DOMBitmapItem name=\"{0}\" itemID=\"{1}\" sourceLastImported=\"1\" externalFileSize=\"{2}\"{how} quality=\"80\" href=\"{0}\" bitmapDataHRef=\"{dat}\" frameRight=\"{3}\" frameBottom=\"{4}\"{5}/>\n",
            escape(name), item_id(id), file.len(), pic.width * 20, pic.height * 20, self.linkage(id)
        );

        Ok(Media { tag: text, files: vec![(format!("LIBRARY/{name}"), file), (format!("bin/{dat}"), raw)] })
    }

    fn sound(&self, id: u16) -> Result<Media> {
        let clip = sound::clip(self.doc, id)?;
        let pcm = clip.pcm()?;
        let name = self.item(id);
        let dat = format!("M {id} 1.dat");
        let wide = match pcm.channels {
            1 => "Mono",
            _ => "Stereo",
        };
        let wav = pcm.wav();
        let mp3 = match clip.format.compression {
            AudioCompression::Mp3 => " exportFormat=\"5\" exportBits=\"13\"",
            AudioCompression::Adpcm => " exportFormat=\"1\" exportBits=\"2\"",
            _ => " exportFormat=\"0\"",
        };
        let text = format!(
            "<DOMSoundItem name=\"{0}\" itemID=\"{1}\" sourceLastImported=\"1\" externalFileSize=\"{2}\" href=\"{0}\" soundDataHRef=\"{dat}\" format=\"{3}kHz 16bit {wide}\"{mp3} sampleCount=\"{4}\"{5}/>\n",
            escape(name), item_id(id), wav.len(), pcm.rate / 1000, pcm.samples.len() / pcm.channels.max(1) as usize, self.linkage(id)
        );

        Ok(Media { tag: text, files: vec![(format!("LIBRARY/{name}"), wav), (format!("bin/{dat}"), pcm.bytes())] })
    }

    fn fonts(&self) -> String {
        let mut out = String::new();
        for c in self.doc.chars.values().filter(|c| c.kind == Kind::Font) {
            let f = match self.stage.font(c.id) {
                Some(f) if !f.glyphs.is_empty() && !f.name.is_empty() => f,
                _ => continue,
            };
            let text: String = f.codes.iter().filter_map(|c| char::from_u32(*c as u32)).filter(|c| !c.is_control()).collect();
            let _ = writeln!(out, "<DOMFontItem name=\"Font {0}\" itemID=\"{1}\" font=\"{2}\" size=\"0\" id=\"{0}\" embeddedCharacters=\"{3}\"{4}/>", c.id, item_id(c.id), escape(&self.face(Some(c.id), None)), escape(&text), self.linkage(c.id));
        }

        out
    }
}

pub fn png(b: &bitmap::Bitmap) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new_with_quality(&mut out, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::Adaptive);
    image::ImageEncoder::write_image(enc, &b.rgba, b.width, b.height, image::ExtendedColorType::Rgba8)?;

    Ok(out)
}

fn name_all(doc: &Document) -> BTreeMap<u16, String> {
    let mut out = BTreeMap::new();
    for c in doc.chars.values() {
        let base = c.name.as_ref().map(|n| n.chars().map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        }).collect::<String>());
        let name = match c.kind {
            Kind::Image => {
                let jpeg = doc.char_tag(c.id).and_then(|t| bitmap::original(doc, t).ok()).is_some_and(|(k, _)| matches!(k, Source::Jpeg));
                let solid = jpeg && !matches!(doc.char_tag(c.id).and_then(|t| t.kind()), Some(swf::TagCode::DefineBitsJpeg3 | swf::TagCode::DefineBitsJpeg4));
                let ext = match solid {
                    true => "jpg",
                    false => "png",
                };

                format!("{}.{ext}", base.unwrap_or_else(|| format!("Bitmap {}", c.id)))
            }
            Kind::Sound => format!("{}.wav", base.unwrap_or_else(|| format!("Sound {}", c.id))),
            Kind::Font | Kind::EditText | Kind::Binary | Kind::Video => continue,
            _ => base.unwrap_or_else(|| format!("Symbol {}", c.id)),
        };
        let taken = out.values().any(|v| *v == name);
        out.insert(c.id, match taken {
            true => format!("{} {name}", c.id),
            false => name,
        });
    }

    out
}

pub fn build(stage: &Stage, scripts: &Scripts) -> Result<Package> {
    let doc: &Document = &stage.doc;
    let mut actions: HashMap<(Option<u16>, usize), Vec<&Script>> = HashMap::new();
    for s in &scripts.list {
        if let Spot::Action { owner, tag, .. } = s.spot {
            actions.entry((owner, tag)).or_default().push(s);
        }
    }

    let mut w = Writer { stage, doc, names: name_all(doc), actions, scripts, notes: Mutex::new(Vec::new()) };
    let ids: Vec<(u16, Kind)> = doc.chars.values().map(|c| (c.id, c.kind)).collect();
    let media: Vec<(u16, Result<Media>)> = ids.par_iter().filter_map(|(id, k)| match k {
        Kind::Image => Some((*id, w.image(*id))),
        Kind::Sound => Some((*id, w.sound(*id))),
        _ => None,
    }).collect();
    let mut files = Vec::new();
    let mut items = String::new();
    for (id, m) in media {
        match m {
            Ok(m) => {
                items.push_str(&m.tag);
                files.extend(m.files);
            }
            Err(e) => {
                w.notes.lock().push(format!("Character {id} was left out: {e}"));
                w.names.remove(&id);
            }
        }
    }

    if ids.iter().any(|(_, k)| *k == Kind::Video) {
        w.note("Embedded video isn't placed in the FLA. Export it separately as FLV and import it.");
    }

    let symbols: Vec<(u16, String)> = ids.par_iter().filter_map(|(id, _)| w.symbol(*id).map(|s| (*id, s))).collect();
    let mut include = String::new();
    for (id, text) in symbols {
        let _ = writeln!(include, "<Include href=\"{}.xml\" itemID=\"{}\" loadImmediate=\"false\" lastModified=\"1\"/>", escape(w.item(id)), item_id(id));
        files.push((format!("LIBRARY/{}.xml", w.item(id)), text.into_bytes()));
    }

    let size = &doc.header.stage_size;
    let root = w.layers(None, &stage.timeline(None));
    let back = doc.background.map(hex).unwrap_or_else(|| "#ffffff".into());
    let dom = format!(
        "<DOMDocument {NS} currentTimeline=\"1\" xflVersion=\"2.2\" creatorInfo=\"Flense\" platform=\"Windows\" versionInfo=\"Saved by Flense\" majorVersion=\"12\" buildNumber=\"481\" nextSceneIdentifier=\"2\" playOptionsPlayLoop=\"false\" playOptionsPlayPages=\"false\" playOptionsPlayFrameActions=\"false\" autoSaveHasPrompted=\"true\" backgroundColor=\"{back}\" frameRate=\"{}\" width=\"{}\" height=\"{}\">\n<fonts>\n{}</fonts>\n<media>\n{items}</media>\n<symbols>\n{include}</symbols>\n<timelines><DOMTimeline name=\"Scene 1\"><layers>\n{root}</layers></DOMTimeline></timelines>\n</DOMDocument>\n",
        doc.fps(), (size.x_max - size.x_min).to_pixels(), (size.y_max - size.y_min).to_pixels(), w.fonts()
    );
    files.insert(0, ("DOMDocument.xml".into(), dom.into_bytes()));
    files.insert(1, ("PublishSettings.xml".into(), publish(doc).into_bytes()));
    let classes: Vec<(String, String)> = scripts.list.par_iter().filter(|s| is_class(doc, s)).filter_map(|s| Some((format!("{}.as", s.path), scripts.source(doc, s).ok()?))).collect();
    let notes = w.notes.into_inner();

    Ok(Package { files, classes, notes })
}

fn is_class(doc: &Document, s: &Script) -> bool {
    match s.spot {
        Spot::Class { .. } => true,
        Spot::Action { owner: None, tag, .. } => matches!(doc.tags[tag].parse(doc.version()), Ok(Tag::DoInitAction { id, .. }) if doc.names.get(&id).is_some_and(|n| n.starts_with("__Packages."))),
        _ => false,
    }
}

fn publish(doc: &Document) -> String {
    let main = doc.names.get(&0).map(|n| escape(n)).unwrap_or_default();
    let name = escape(doc.title().trim_end_matches(".swf"));
    let script = match doc.as3 {
        true => 3,
        false => 2,
    };

    format!(
        "<flash_profiles>\n<flash_profile version=\"1.0\" name=\"Default\" current=\"true\">\n<PublishFormatProperties enabled=\"true\">\n<defaultNames>1</defaultNames>\n<flash>1</flash>\n<html>0</html>\n<flashFileName>{name}.swf</flashFileName>\n</PublishFormatProperties>\n<PublishFlashProperties enabled=\"true\">\n<Version>{}</Version>\n<ExternalPlayer></ExternalPlayer>\n<ActionScriptVersion>{script}</ActionScriptVersion>\n<CompressMovie>1</CompressMovie>\n<StreamUse8kSampleRate>0</StreamUse8kSampleRate>\n<DocumentClass>{main}</DocumentClass>\n<AS3PackagePaths>.</AS3PackagePaths>\n<PackagePaths>.</PackagePaths>\n<AS3Strict>1</AS3Strict>\n</PublishFlashProperties>\n</flash_profile>\n</flash_profiles>\n",
        doc.version()
    )
}

impl Package {
    pub fn fla(&self) -> Result<Vec<u8>> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in &self.files {
            z.start_file(name.as_str(), opt)?;
            z.write_all(data)?;
        }

        Ok(z.finish()?.into_inner())
    }
}
