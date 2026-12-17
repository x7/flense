use std::collections::BTreeMap;
use std::sync::Arc;

use swf::{BlendMode, Color, Filter, PlaceObject, PlaceObjectAction, Tag, TagCode};

use crate::document::{Document, RawTag};
use crate::geom::{Mat, Tint};

#[derive(Clone, Debug)]
pub struct Placed {
    pub id: u16,
    pub depth: u16,
    pub matrix: Mat,
    pub tint: Tint,
    pub ratio: u16,
    pub name: Option<String>,
    pub clip_depth: Option<u16>,
    pub filters: Vec<Filter>,
    pub blend: BlendMode,
    pub visible: bool,
    pub background: Option<Color>,
    pub since: usize,
    pub tag: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub label: Option<String>,
    pub placed: Vec<Arc<Placed>>,
    pub scripts: Vec<usize>,
    pub sounds: Vec<u16>,
}

#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub frames: Vec<Frame>,
}

impl Timeline {
    pub fn of(doc: &Document, sprite: Option<u16>) -> Timeline {
        match sprite {
            None => build(doc, &doc.tags),
            Some(id) => doc.char_tag(id).map(|t| build(doc, &t.kids())).unwrap_or_default(),
        }
    }

    pub fn frame(&self, idx: usize) -> Option<&Frame> {
        match self.frames.len() {
            0 => None,
            n => self.frames.get(idx % n),
        }
    }
}

fn build(doc: &Document, tags: &[RawTag]) -> Timeline {
    let mut out = Timeline::default();
    let mut list: BTreeMap<u16, Arc<Placed>> = BTreeMap::new();
    let mut frame = Frame::default();
    let mut pending = false;
    for (idx, tag) in tags.iter().enumerate() {
        match tag.kind() {
            Some(TagCode::ShowFrame) => {
                frame.placed = list.values().cloned().collect();
                out.frames.push(std::mem::take(&mut frame));
                pending = false;
                continue;
            }
            Some(TagCode::DoAction) => {
                frame.scripts.push(idx);
                continue;
            }
            Some(TagCode::PlaceObject | TagCode::PlaceObject2 | TagCode::PlaceObject3 | TagCode::PlaceObject4 | TagCode::RemoveObject | TagCode::RemoveObject2 | TagCode::FrameLabel | TagCode::StartSound) => {}
            _ => continue,
        }

        pending = true;
        match tag.parse(doc.version()) {
            Ok(Tag::PlaceObject(p)) => place(doc, &mut list, &p, out.frames.len(), idx),
            Ok(Tag::RemoveObject(r)) => {
                list.remove(&r.depth);
            }
            Ok(Tag::FrameLabel(l)) => frame.label = Some(doc.text(l.label)),
            Ok(Tag::StartSound(s)) => frame.sounds.push(s.id),
            _ => {}
        }
    }

    if pending {
        frame.placed = list.values().cloned().collect();
        out.frames.push(frame);
    }

    out
}

fn place(doc: &Document, list: &mut BTreeMap<u16, Arc<Placed>>, p: &PlaceObject, now: usize, tag: usize) {
    let by_class = || p.class_name.map(|n| doc.text(n)).and_then(|n| doc.names.iter().find(|(_, v)| **v == n).map(|(id, _)| *id));
    let old = list.get(&p.depth);
    let mut next = match (p.action, old) {
        (PlaceObjectAction::Place(id), _) => fresh(id, p.depth, now),
        (PlaceObjectAction::Replace(id), Some(prev)) => Placed { id, since: now, ..(**prev).clone() },
        (PlaceObjectAction::Replace(id), None) => fresh(id, p.depth, now),
        (_, Some(prev)) => (**prev).clone(),
        (_, None) => match by_class() {
            Some(id) => fresh(id, p.depth, now),
            None => return,
        },
    };

    next.matrix = p.matrix.as_ref().map(Mat::from_swf).unwrap_or(next.matrix);
    next.tint = p.color_transform.as_ref().map(Tint::from_swf).unwrap_or(next.tint);
    next.ratio = p.ratio.unwrap_or(next.ratio);
    next.clip_depth = p.clip_depth.or(next.clip_depth);
    next.blend = p.blend_mode.unwrap_or(next.blend);
    next.visible = p.is_visible.unwrap_or(next.visible);
    next.background = p.background_color.or(next.background);
    if let Some(name) = p.name {
        next.name = Some(doc.text(name));
    }

    if next.tag == 0 || !matches!(p.action, PlaceObjectAction::Modify) {
        next.tag = tag;
    }

    if let Some(filters) = &p.filters {
        next.filters = filters.clone();
    }

    list.insert(p.depth, Arc::new(next));
}

fn fresh(id: u16, depth: u16, now: usize) -> Placed {
    Placed { id, depth, matrix: Mat::IDENTITY, tint: Tint::NONE, ratio: 0, name: None, clip_depth: None, filters: Vec::new(), blend: BlendMode::Normal, visible: true, background: None, since: now, tag: 0 }
}
