use std::collections::HashMap;

use swf::{Color, DefineMorphShape, FillStyle, Fixed8, Gradient, GradientRecord, LineStyle, Matrix, Point, PointDelta, ShapeRecord, ShapeStyles, Twips};

use crate::geom::Bounds;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(i32, i32),
    Line(i32, i32),
    Quad(i32, i32, i32, i32),
}

#[derive(Clone, Debug)]
pub enum Ink {
    Fill(FillStyle),
    Stroke(LineStyle),
}

#[derive(Clone, Debug)]
pub struct Outline {
    pub ink: Ink,
    pub segs: Vec<Seg>,
    pub nonzero: bool,
}

#[derive(Clone, Copy)]
struct Edge {
    from: (i32, i32),
    ctrl: Option<(i32, i32)>,
    to: (i32, i32),
}

impl Edge {
    fn flipped(self) -> Edge {
        Edge { from: self.to, ctrl: self.ctrl, to: self.from }
    }

    fn seg(&self) -> Seg {
        match self.ctrl {
            Some((cx, cy)) => Seg::Quad(cx, cy, self.to.0, self.to.1),
            None => Seg::Line(self.to.0, self.to.1),
        }
    }
}

struct Builder {
    fills: Vec<FillStyle>,
    lines: Vec<LineStyle>,
    fill_edges: Vec<Vec<Edge>>,
    line_segs: Vec<Vec<Seg>>,
    nonzero: bool,
    out: Vec<Outline>,
}

impl Builder {
    fn new(fills: &[FillStyle], lines: &[LineStyle], nonzero: bool) -> Builder {
        Builder { fills: fills.to_vec(), lines: lines.to_vec(), fill_edges: vec![Vec::new(); fills.len()], line_segs: vec![Vec::new(); lines.len()], nonzero, out: Vec::new() }
    }

    fn flush(&mut self) {
        for (style, edges) in self.fills.iter().zip(&mut self.fill_edges) {
            let segs = chain(std::mem::take(edges));
            if !segs.is_empty() {
                self.out.push(Outline { ink: Ink::Fill(style.clone()), segs, nonzero: self.nonzero });
            }
        }

        for (style, segs) in self.lines.iter().zip(&mut self.line_segs) {
            if !segs.is_empty() {
                self.out.push(Outline { ink: Ink::Stroke(style.clone()), segs: std::mem::take(segs), nonzero: self.nonzero });
            }
        }
    }

    fn restyle(&mut self, styles: &ShapeStyles) {
        self.flush();
        self.fills = styles.fill_styles.clone();
        self.lines = styles.line_styles.clone();
        self.fill_edges = vec![Vec::new(); self.fills.len()];
        self.line_segs = vec![Vec::new(); self.lines.len()];
    }

    fn edge(&mut self, edge: Edge, pen: &Pen) {
        if let Some(list) = slot(&mut self.fill_edges, pen.fill1) {
            list.push(edge);
        }

        if let Some(list) = slot(&mut self.fill_edges, pen.fill0) {
            list.push(edge.flipped());
        }

        if let Some(list) = slot(&mut self.line_segs, pen.line) {
            if list.last().map(end_of) != Some(edge.from) {
                list.push(Seg::Move(edge.from.0, edge.from.1));
            }

            list.push(edge.seg());
        }
    }
}

fn slot<T>(lists: &mut [T], style: u32) -> Option<&mut T> {
    match style {
        0 => None,
        n => lists.get_mut(n as usize - 1),
    }
}

fn end_of(seg: &Seg) -> (i32, i32) {
    match *seg {
        Seg::Move(x, y) | Seg::Line(x, y) | Seg::Quad(_, _, x, y) => (x, y),
    }
}

fn chain(edges: Vec<Edge>) -> Vec<Seg> {
    let mut starts: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate().rev() {
        starts.entry(e.from).or_default().push(i);
    }

    let mut used = vec![false; edges.len()];
    let mut segs = Vec::with_capacity(edges.len() + 8);
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }

        let home = edges[first].from;
        segs.push(Seg::Move(home.0, home.1));
        let mut next = Some(first);
        while let Some(i) = next {
            used[i] = true;
            segs.push(edges[i].seg());
            next = take_next(&mut starts, &used, edges[i].to, home);
        }
    }

    segs
}

fn take_next(starts: &mut HashMap<(i32, i32), Vec<usize>>, used: &[bool], at: (i32, i32), home: (i32, i32)) -> Option<usize> {
    if at == home {
        return None;
    }

    let list = starts.get_mut(&at)?;
    while let Some(i) = list.pop() {
        if !used[i] {
            return Some(i);
        }
    }

    None
}

#[derive(Default)]
struct Pen {
    x: i32,
    y: i32,
    fill0: u32,
    fill1: u32,
    line: u32,
}

impl Pen {
    fn step(&self, d: &PointDelta<Twips>) -> (i32, i32) {
        (self.x.wrapping_add(d.dx.get()), self.y.wrapping_add(d.dy.get()))
    }

    fn go(&mut self, to: (i32, i32)) {
        self.x = to.0;
        self.y = to.1;
    }
}

pub fn outlines(fills: &[FillStyle], lines: &[LineStyle], records: &[ShapeRecord], nonzero: bool) -> Vec<Outline> {
    let mut b = Builder::new(fills, lines, nonzero);
    let mut pen = Pen::default();
    for rec in records {
        let from = (pen.x, pen.y);
        match rec {
            ShapeRecord::StyleChange(sc) => {
                if let Some(styles) = &sc.new_styles {
                    b.restyle(styles);
                    pen.fill0 = 0;
                    pen.fill1 = 0;
                    pen.line = 0;
                }

                if let Some(p) = sc.move_to {
                    pen.go((p.x.get(), p.y.get()));
                }

                pen.fill0 = sc.fill_style_0.unwrap_or(pen.fill0);
                pen.fill1 = sc.fill_style_1.unwrap_or(pen.fill1);
                pen.line = sc.line_style.unwrap_or(pen.line);
            }
            ShapeRecord::StraightEdge { delta } => {
                let to = pen.step(delta);
                b.edge(Edge { from, ctrl: None, to }, &pen);
                pen.go(to);
            }
            ShapeRecord::CurvedEdge { control_delta, anchor_delta } => {
                let ctrl = pen.step(control_delta);
                pen.go(ctrl);
                let to = pen.step(anchor_delta);
                b.edge(Edge { from, ctrl: Some(ctrl), to }, &pen);
                pen.go(to);
            }
        }
    }

    b.flush();

    b.out
}

pub fn glyph(records: &[ShapeRecord]) -> Vec<Seg> {
    let solid = [FillStyle::Color(Color::BLACK)];

    outlines(&solid, &[], records, false).into_iter().flat_map(|o| o.segs).collect()
}

pub fn bounds(segs: &[Seg]) -> Bounds {
    let mut out = Bounds::EMPTY;
    for seg in segs {
        let (x, y) = end_of(seg);
        out.add(x as f64 / 20.0, y as f64 / 20.0);
        if let Seg::Quad(cx, cy, _, _) = *seg {
            out.add(cx as f64 / 20.0, cy as f64 / 20.0);
        }
    }

    out
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn mix_twips(a: Twips, b: Twips, t: f64) -> Twips {
    Twips::new(mix(a.get() as f64, b.get() as f64, t).round() as i32)
}

fn mix_color(a: Color, b: Color, t: f64) -> Color {
    let ch = |x: u8, y: u8| mix(x as f64, y as f64, t).round() as u8;

    Color { r: ch(a.r, b.r), g: ch(a.g, b.g), b: ch(a.b, b.b), a: ch(a.a, b.a) }
}

fn mix_matrix(a: &Matrix, b: &Matrix, t: f64) -> Matrix {
    let f = |x: swf::Fixed16, y: swf::Fixed16| swf::Fixed16::from_f64(mix(x.to_f64(), y.to_f64(), t));

    Matrix { a: f(a.a, b.a), b: f(a.b, b.b), c: f(a.c, b.c), d: f(a.d, b.d), tx: mix_twips(a.tx, b.tx, t), ty: mix_twips(a.ty, b.ty, t) }
}

fn mix_gradient(a: &Gradient, b: &Gradient, t: f64) -> Gradient {
    let stop = |(x, y): (&GradientRecord, &GradientRecord)| GradientRecord { ratio: mix(x.ratio as f64, y.ratio as f64, t).round() as u8, color: mix_color(x.color, y.color, t) };

    Gradient { matrix: mix_matrix(&a.matrix, &b.matrix, t), spread: a.spread, interpolation: a.interpolation, records: a.records.iter().zip(&b.records).map(stop).collect() }
}

fn mix_fill(a: &FillStyle, b: &FillStyle, t: f64) -> FillStyle {
    match (a, b) {
        (FillStyle::Color(x), FillStyle::Color(y)) => FillStyle::Color(mix_color(*x, *y, t)),
        (FillStyle::LinearGradient(x), FillStyle::LinearGradient(y)) => FillStyle::LinearGradient(mix_gradient(x, y, t)),
        (FillStyle::RadialGradient(x), FillStyle::RadialGradient(y)) => FillStyle::RadialGradient(mix_gradient(x, y, t)),
        (FillStyle::FocalGradient { gradient: x, focal_point: p }, FillStyle::FocalGradient { gradient: y, focal_point: q }) => {
            FillStyle::FocalGradient { gradient: mix_gradient(x, y, t), focal_point: Fixed8::from_f64(mix(p.to_f64(), q.to_f64(), t)) }
        }
        (FillStyle::Bitmap { id, matrix: x, is_smoothed, is_repeating }, FillStyle::Bitmap { matrix: y, .. }) => {
            FillStyle::Bitmap { id: *id, matrix: mix_matrix(x, y, t), is_smoothed: *is_smoothed, is_repeating: *is_repeating }
        }
        _ => a.clone(),
    }
}

fn halves(rec: &ShapeRecord) -> Option<(PointDelta<Twips>, PointDelta<Twips>)> {
    match rec {
        ShapeRecord::CurvedEdge { control_delta, anchor_delta } => Some((*control_delta, *anchor_delta)),
        ShapeRecord::StraightEdge { delta } => {
            let half = PointDelta::new(Twips::new(delta.dx.get() / 2), Twips::new(delta.dy.get() / 2));
            let rest = PointDelta::new(delta.dx - half.dx, delta.dy - half.dy);

            Some((half, rest))
        }
        ShapeRecord::StyleChange(_) => None,
    }
}

fn mix_delta(a: &PointDelta<Twips>, b: &PointDelta<Twips>, t: f64) -> PointDelta<Twips> {
    PointDelta::new(mix_twips(a.dx, b.dx, t), mix_twips(a.dy, b.dy, t))
}

fn mix_edge(a: &ShapeRecord, b: &ShapeRecord, t: f64) -> Option<ShapeRecord> {
    if let (ShapeRecord::StraightEdge { delta: x }, ShapeRecord::StraightEdge { delta: y }) = (a, b) {
        return Some(ShapeRecord::StraightEdge { delta: mix_delta(x, y, t) });
    }

    let (ac, aa) = halves(a)?;
    let (bc, ba) = halves(b)?;

    Some(ShapeRecord::CurvedEdge { control_delta: mix_delta(&ac, &bc, t), anchor_delta: mix_delta(&aa, &ba, t) })
}

pub fn morph_styles(m: &DefineMorphShape, ratio: u16) -> (Vec<FillStyle>, Vec<LineStyle>) {
    let t = ratio as f64 / 65535.0;
    let fills = m.start.fill_styles.iter().zip(&m.end.fill_styles).map(|(a, b)| mix_fill(a, b, t)).collect();
    let lines = m.start.line_styles.iter().zip(&m.end.line_styles).map(|(a, b)| a.clone().with_width(mix_twips(a.width(), b.width(), t)).with_fill_style(mix_fill(a.fill_style(), b.fill_style(), t))).collect();

    (fills, lines)
}

pub fn morph(m: &DefineMorphShape, ratio: u16) -> Vec<Outline> {
    let (fills, lines, records) = morph_records(m, ratio);

    outlines(&fills, &lines, &records, false)
}

pub fn morph_records(m: &DefineMorphShape, ratio: u16) -> (Vec<FillStyle>, Vec<LineStyle>, Vec<ShapeRecord>) {
    let t = ratio as f64 / 65535.0;
    let (fills, lines) = morph_styles(m, ratio);
    let mut records = Vec::with_capacity(m.start.shape.len());
    let mut ends = m.end.shape.iter().peekable();
    let mut start_at = Point::new(Twips::ZERO, Twips::ZERO);
    let mut end_at = start_at;
    for rec in &m.start.shape {
        if let ShapeRecord::StyleChange(sc) = rec {
            let mut change = sc.clone();
            start_at = sc.move_to.unwrap_or(start_at);
            while let Some(ShapeRecord::StyleChange(other)) = ends.peek() {
                end_at = other.move_to.unwrap_or(end_at);
                ends.next();
            }

            change.move_to = sc.move_to.map(|_| Point::new(mix_twips(start_at.x, end_at.x, t), mix_twips(start_at.y, end_at.y, t)));
            records.push(ShapeRecord::StyleChange(change));
            continue;
        }

        while let Some(ShapeRecord::StyleChange(other)) = ends.peek() {
            end_at = other.move_to.unwrap_or(end_at);
            ends.next();
        }

        let mixed = ends.next().and_then(|other| mix_edge(rec, other, t));
        records.push(mixed.unwrap_or_else(|| rec.clone()));
    }

    (fills, lines, records)
}
