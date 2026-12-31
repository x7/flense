use std::collections::HashMap;

use swf::{Point, PointDelta, ShapeRecord, Twips};
use usvg::tiny_skia_path::{Path, PathBuilder};

use crate::import::{Pen, trace};

type Spot = (i32, i32);

struct Curve {
    a: Spot,
    c: Option<Spot>,
    b: Spot,
}

#[derive(Clone, Copy)]
struct Edge {
    a: Spot,
    b: Spot,
    area: usize,
    curve: usize,
    from: f64,
    to: f64,
}

struct Side {
    edge: Edge,
    wind: Vec<i32>,
}

#[derive(Clone)]
pub struct Area {
    pub path: Path,
    pub evenodd: bool,
}

fn curves(path: &Path) -> Vec<Curve> {
    let mut pen = Pen::new(1.0, 1.0, false);
    trace(&mut pen, path);
    let mut at = (0, 0);
    let mut out = Vec::new();
    let by = |p: Spot, d: PointDelta<Twips>| (p.0 + d.dx.get(), p.1 + d.dy.get());
    for r in pen.out {
        let (c, b) = match r {
            ShapeRecord::StyleChange(s) => {
                at = s.move_to.map_or(at, |p: Point<Twips>| (p.x.get(), p.y.get()));
                continue;
            }
            ShapeRecord::StraightEdge { delta } => (None, by(at, delta)),
            ShapeRecord::CurvedEdge { control_delta, anchor_delta } => {
                let c = by(at, control_delta);

                (Some(c), by(c, anchor_delta))
            }
        };
        out.push(Curve { a: at, c, b });
        at = b;
    }

    out
}

fn edges(curves: &[Curve], first: usize, area: usize, out: &mut Vec<Edge>) {
    for (i, q) in curves.iter().enumerate() {
        let curve = first + i;
        let Some(c) = q.c else {
            out.push(Edge { a: q.a, b: q.b, area, curve, from: 0.0, to: 1.0 });
            continue;
        };
        let bend = ((q.a.0 - 2 * c.0 + q.b.0) as f64).hypot((q.a.1 - 2 * c.1 + q.b.1) as f64);
        let parts = (bend.sqrt().ceil() as usize).clamp(1, 64);
        let start = out.len();
        let (mut last, mut from) = (q.a, 0.0);
        for n in 1..=parts {
            let t = n as f64 / parts as f64;
            let f = |a: i32, c: i32, b: i32| ((1.0 - t) * (1.0 - t) * a as f64 + 2.0 * (1.0 - t) * t * c as f64 + t * t * b as f64).round() as i32;
            let p = (f(q.a.0, c.0, q.b.0), f(q.a.1, c.1, q.b.1));
            if p != last {
                out.push(Edge { a: last, b: p, area, curve, from, to: t });
                (last, from) = (p, t);
            }
        }

        if let Some(e) = out[start..].last_mut() {
            e.to = 1.0;
        }
    }
}

fn turn(a: Spot, b: Spot, p: Spot) -> i64 {
    (b.0 - a.0) as i64 * (p.1 - a.1) as i64 - (b.1 - a.1) as i64 * (p.0 - a.0) as i64
}

fn along(e: &Edge, p: Spot) -> f64 {
    let (dx, dy) = ((e.b.0 - e.a.0) as f64, (e.b.1 - e.a.1) as f64);

    ((p.0 - e.a.0) as f64 * dx + (p.1 - e.a.1) as f64 * dy) / (dx * dx + dy * dy)
}

fn holds(e: &Edge, p: Spot) -> bool {
    p != e.a && p != e.b && turn(e.a, e.b, p) == 0 && (0.0..=1.0).contains(&along(e, p))
}

fn meet(e: &Edge, f: &Edge) -> (Vec<Spot>, Vec<Spot>) {
    let on = |e: &Edge, f: &Edge| [f.a, f.b].into_iter().filter(|p| holds(e, *p)).collect::<Vec<_>>();
    let (mut es, mut fs) = (on(e, f), on(f, e));
    let (p, q) = (turn(e.a, e.b, f.a), turn(e.a, e.b, f.b));
    let across = p.signum() * q.signum() < 0 && turn(f.a, f.b, e.a).signum() * turn(f.a, f.b, e.b).signum() < 0;
    if across {
        let t = p as f64 / (p - q) as f64;
        let at = |a: i32, b: i32| (a as f64 + (b - a) as f64 * t).round() as i32;
        let x = (at(f.a.0, f.b.0), at(f.a.1, f.b.1));
        es.extend((x != e.a && x != e.b).then_some(x));
        fs.extend((x != f.a && x != f.b).then_some(x));
    }

    (es, fs)
}

struct Rows {
    low: i32,
    step: i32,
    all: Vec<Vec<usize>>,
}

impl Rows {
    fn new<'a>(list: impl ExactSizeIterator<Item = &'a Edge> + Clone) -> Rows {
        let ys = || list.clone().flat_map(|e| [e.a.1, e.b.1]);
        let (low, high) = (ys().min().unwrap_or(0), ys().max().unwrap_or(0));
        let count = (list.len() / 8).clamp(1, 1024);
        let step = (high - low) / count as i32 + 1;
        let mut out = Rows { low, step, all: vec![Vec::new(); count] };
        for (i, e) in list.enumerate() {
            let rows = out.at(e.a.1.min(e.b.1))..=out.at(e.a.1.max(e.b.1));
            out.all[rows].iter_mut().for_each(|r| r.push(i));
        }

        out
    }

    fn at(&self, y: i32) -> usize {
        ((y - self.low) / self.step) as usize
    }
}

fn split(mut list: Vec<Edge>) -> Vec<Edge> {
    for _ in 0..16 {
        list.sort_by_key(|e| e.a.0.min(e.b.0));
        let mut cuts: Vec<Vec<Spot>> = vec![Vec::new(); list.len()];
        let rows = Rows::new(list.iter());
        let mut live: Vec<usize> = Vec::new();
        for (n, row) in rows.all.iter().enumerate() {
            live.clear();
            for i in row {
                let e = &list[*i];
                let left = e.a.0.min(e.b.0);
                live.retain(|j| list[*j].a.0.max(list[*j].b.0) >= left);
                for j in &live {
                    let f = &list[*j];
                    let top = f.a.1.min(f.b.1).max(e.a.1.min(e.b.1));
                    if top > f.a.1.max(f.b.1) || top > e.a.1.max(e.b.1) || rows.at(top) != n {
                        continue;
                    }

                    let (es, fs) = meet(e, f);
                    cuts[*i].extend(es);
                    cuts[*j].extend(fs);
                }
                live.push(*i);
            }
        }

        if cuts.iter().all(|c| c.is_empty()) {
            break;
        }

        list = list.iter().zip(cuts).flat_map(|(e, mut cut)| {
            cut.sort_by(|p, q| along(e, *p).total_cmp(&along(e, *q)));
            cut.dedup();
            let mut out = Vec::with_capacity(cut.len() + 1);
            let (mut a, mut from) = (e.a, e.from);
            for p in cut {
                let to = e.from + (e.to - e.from) * along(e, p).clamp(0.0, 1.0);
                out.push(Edge { a, b: p, from, to, ..*e });
                (a, from) = (p, to);
            }
            out.push(Edge { a, from, ..*e });

            out
        }).collect();
    }

    list
}

fn sides(list: Vec<Edge>, areas: usize) -> Vec<Side> {
    let mut seen: HashMap<(Spot, Spot), usize> = HashMap::new();
    let mut out: Vec<Side> = Vec::new();
    for e in list {
        let i = *seen.entry((e.a.min(e.b), e.a.max(e.b))).or_insert_with(|| {
            out.push(Side { edge: e, wind: vec![0; areas] });

            out.len() - 1
        });
        out[i].wind[e.area] += if out[i].edge.a == e.a { 1 } else { -1 };
    }

    out.retain(|s| s.wind.iter().any(|w| *w != 0));

    out
}

struct Strips<'a> {
    list: &'a [Side],
    rows: Rows,
}

impl Strips<'_> {
    fn wind(&self, twice: Spot, skip: Option<usize>, above: bool, out: &mut [i32]) {
        let row = &self.rows.all[self.rows.at(twice.1.div_euclid(2))];
        for i in row.iter().filter(|i| Some(**i) != skip) {
            let s = &self.list[*i];
            let double = |p: Spot| (p.0 * 2, p.1 * 2);
            let down = s.edge.b.1 > s.edge.a.1;
            let (top, end) = match down {
                true => (double(s.edge.a), double(s.edge.b)),
                false => (double(s.edge.b), double(s.edge.a)),
            };
            let level = match above {
                true => top.1 < twice.1 && twice.1 <= end.1,
                false => top.1 <= twice.1 && twice.1 < end.1,
            };
            if level && turn(top, end, twice) < 0 {
                out.iter_mut().zip(&s.wind).for_each(|(o, w)| *o += if down { *w } else { -w });
            }
        }
    }
}

fn kept(list: &[Side], odd: &[bool], keep: &impl Fn(&[bool]) -> bool) -> Vec<Edge> {
    let strips = Strips { list, rows: Rows::new(list.iter().map(|s| &s.edge)) };
    let full = |w: &[i32]| keep(&w.iter().zip(odd).map(|(w, odd)| if *odd { w % 2 != 0 } else { *w != 0 }).collect::<Vec<_>>());
    let mut out = Vec::new();
    for (i, s) in list.iter().enumerate() {
        let e = &s.edge;
        let mid = (e.a.0 + e.b.0, e.a.1 + e.b.1);
        let mut near = vec![0; odd.len()];
        strips.wind(mid, Some(i), false, &mut near);
        let mut far = near.clone();
        let forward = match e.a.1 == e.b.1 {
            true => {
                far.fill(0);
                strips.wind(mid, Some(i), true, &mut far);

                e.b.0 > e.a.0
            }
            false => {
                let down = e.b.1 > e.a.1;
                far.iter_mut().zip(&s.wind).for_each(|(o, w)| *o += if down { *w } else { -w });

                down
            }
        };
        let (a, b) = (full(&near), full(&far));
        if a != b {
            out.push(match a == forward {
                true => *e,
                false => Edge { a: e.b, b: e.a, from: e.to, to: e.from, ..*e },
            });
        }
    }

    out
}

fn follows(e: &Edge, f: &Edge) -> bool {
    e.curve == f.curve && e.to == f.from && e.b == f.a && (e.to > e.from) == (f.to > f.from)
}

fn loops(list: &[Edge]) -> Vec<Vec<Edge>> {
    let mut next: HashMap<Spot, Vec<usize>> = HashMap::new();
    list.iter().enumerate().for_each(|(i, e)| next.entry(e.a).or_default().push(i));
    let mut out = Vec::new();
    for first in list {
        let Some(open) = next.get_mut(&first.a).filter(|o| !o.is_empty()) else { continue };
        let mut now = list[open.remove(0)];
        let mut ring = vec![now];
        while now.b != first.a {
            let Some(open) = next.get_mut(&now.b).filter(|o| !o.is_empty()) else { break };
            let i = open.iter().position(|i| follows(&now, &list[*i])).unwrap_or(0);
            now = list[open.remove(i)];
            ring.push(now);
        }

        let from = (0..ring.len()).find(|i| !follows(&ring[(i + ring.len() - 1) % ring.len()], &ring[*i])).unwrap_or(0);
        ring.rotate_left(from);
        out.push(ring);
    }

    out
}

fn draw(rings: &[Vec<Edge>], curves: &[Curve]) -> Option<Path> {
    let mut out = PathBuilder::new();
    for ring in rings {
        out.move_to(ring[0].a.0 as f32, ring[0].a.1 as f32);
        for run in ring.chunk_by(follows) {
            let (s, t, b) = (run[0].from, run[run.len() - 1].to, run[run.len() - 1].b);
            let q = &curves[run[0].curve];
            match q.c {
                Some(c) => {
                    let f = |a: i32, c: i32, b: i32| ((1.0 - s) * (1.0 - t) * a as f64 + ((1.0 - s) * t + s * (1.0 - t)) * c as f64 + s * t * b as f64) as f32;
                    out.quad_to(f(q.a.0, c.0, q.b.0), f(q.a.1, c.1, q.b.1), b.0 as f32, b.1 as f32);
                }
                None => out.line_to(b.0 as f32, b.1 as f32),
            }
        }
        out.close();
    }

    out.finish()
}

fn parts(areas: &[&Area]) -> (Vec<Side>, Vec<Curve>) {
    let mut all = Vec::new();
    let mut list = Vec::new();
    for (i, a) in areas.iter().enumerate() {
        let new = curves(&a.path);
        edges(&new, all.len(), i, &mut list);
        all.extend(new);
    }

    (sides(split(list), areas.len()), all)
}

pub fn combine(areas: &[&Area], keep: impl Fn(&[bool]) -> bool) -> Option<Area> {
    let (list, all) = parts(areas);
    let odd: Vec<bool> = areas.iter().map(|a| a.evenodd).collect();

    draw(&loops(&kept(&list, &odd, &keep)), &all).map(|path| Area { path, evenodd: false })
}

pub fn solid(path: &Path) -> Option<Path> {
    let (list, all) = parts(&[&Area { path: path.clone(), evenodd: false }]);
    let [full, holed] = [false, true].map(|odd| kept(&list, &[odd], &|i: &[bool]| i[0]));
    let ends = |l: &[Edge]| l.iter().map(|e| (e.a, e.b)).collect::<Vec<_>>();

    (ends(&full) != ends(&holed)).then(|| draw(&loops(&full), &all)).flatten()
}

pub enum Fit {
    Inside,
    Outside,
    Across,
}

pub struct Region {
    pub area: Area,
    list: Vec<Side>,
}

impl Region {
    pub fn new(area: Area) -> Region {
        let mut list = Vec::new();
        edges(&curves(&area.path), 0, 0, &mut list);

        Region { area, list: list.into_iter().map(|edge| Side { edge, wind: vec![1] }).collect() }
    }

    pub fn fit(&self, path: &Path) -> Fit {
        let b = path.bounds();
        let (x0, y0, x1, y1) = (b.left().round() as i32 + 1, b.top().round() as i32 + 1, b.right().round() as i32 - 1, b.bottom().round() as i32 - 1);
        let hits = |e: &Edge| e.a.0.max(e.b.0) > x0 && e.a.0.min(e.b.0) < x1 && e.a.1.max(e.b.1) > y0 && e.a.1.min(e.b.1) < y1;
        if x0 >= x1 || y0 >= y1 || self.list.iter().any(|s| hits(&s.edge)) {
            return Fit::Across;
        }

        let mut wind = [0];
        let whole = Strips { list: &self.list, rows: Rows { low: i32::MIN / 2, step: i32::MAX, all: vec![(0..self.list.len()).collect()] } };
        whole.wind((x0 + x1, y0 + y1), None, false, &mut wind);

        match wind[0] != 0 && (!self.area.evenodd || wind[0] % 2 != 0) {
            true => Fit::Inside,
            false => Fit::Outside,
        }
    }
}
