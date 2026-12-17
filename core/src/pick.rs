use std::collections::BTreeSet;
use std::sync::Arc;

use tiny_skia::Pixmap;

use crate::document::Kind;
use crate::geom::{Bounds, Mat};
use crate::render::Stage;
use crate::timeline::Placed;

#[derive(Clone)]
pub struct Shown {
    pub placed: Arc<Placed>,
    pub age: usize,
}

pub struct Shot<'a> {
    pub id: Option<u16>,
    pub frame: usize,
    pub view: Bounds,
    pub zoom: f64,
    pub hidden: &'a BTreeSet<u16>,
    pub nudge: Option<(u16, Mat)>,
}

impl Stage {
    pub fn shown(&self, id: Option<u16>, frame: usize) -> Vec<Shown> {
        let kind = id.and_then(|id| self.doc.chars.get(&id)).map(|c| c.kind);
        match kind {
            None | Some(Kind::Sprite) => {
                let tl = self.timeline(id);
                let at = frame % tl.frames.len().max(1);

                tl.frame(at).map(|f| f.placed.iter().map(|p| Shown { placed: p.clone(), age: at.saturating_sub(p.since) }).collect()).unwrap_or_default()
            }
            Some(Kind::Button) => self.button_list(id.unwrap_or(0), frame).into_iter().map(|placed| Shown { placed, age: 0 }).collect(),
            _ => Vec::new(),
        }
    }

    pub fn shown_bounds(&self, s: &Shown) -> Bounds {
        self.char_bounds(s.placed.id, s.age).through(&s.placed.matrix)
    }

    pub fn shoot(&self, shot: &Shot) -> Option<Pixmap> {
        let plain = (shot.hidden.is_empty() && shot.nudge.is_none()) || !self.has_list(shot.id);
        if let Some(id) = shot.id.filter(|_| plain) {
            return self.render_char(id, shot.frame, shot.view, shot.zoom);
        }

        let mut keep: Vec<Shown> = self.shown(shot.id, shot.frame).into_iter().filter(|s| !shot.hidden.contains(&s.placed.depth)).collect();
        for s in keep.iter_mut() {
            if let Some((_, by)) = shot.nudge.filter(|n| n.0 == s.placed.depth) {
                s.placed = Arc::new(Placed { matrix: by.then(&s.placed.matrix), ..(*s.placed).clone() });
            }
        }

        self.render_shown(&keep, shot.view, shot.zoom)
    }

    pub fn has_list(&self, id: Option<u16>) -> bool {
        match id.and_then(|id| self.doc.chars.get(&id)) {
            Some(c) => matches!(c.kind, Kind::Sprite | Kind::Button),
            None => id.is_none(),
        }
    }

    pub fn hit(&self, id: Option<u16>, frame: usize, x: f64, y: f64, zoom: f64, hidden: &BTreeSet<u16>) -> Option<u16> {
        let reach = 1.5 / zoom;
        let spot = Bounds { x0: x - reach, y0: y - reach, x1: x + reach, y1: y + reach };
        let list = self.shown(id, frame);
        let mut near: Vec<(&Shown, Bounds)> = Vec::new();
        for s in list.iter().rev().filter(|s| s.placed.visible && s.placed.clip_depth.is_none() && !hidden.contains(&s.placed.depth)) {
            let b = self.shown_bounds(s);
            if b.is_empty() || b.x0 > spot.x1 || b.x1 < spot.x0 || b.y0 > spot.y1 || b.y1 < spot.y0 {
                continue;
            }

            let solid = self.render_shown(std::slice::from_ref(s), spot, zoom).is_some_and(|p| p.pixels().iter().any(|c| c.alpha() > 10));
            if solid {
                return Some(s.placed.depth);
            }

            near.push((s, b));
        }

        let loose = near.into_iter().filter(|(s, _)| self.doc.chars.get(&s.placed.id).is_some_and(|c| matches!(c.kind, Kind::EditText | Kind::Text | Kind::Button)));

        loose.min_by(|a, b| (a.1.width() * a.1.height()).total_cmp(&(b.1.width() * b.1.height()))).map(|(s, _)| s.placed.depth)
    }
}
