use std::collections::BTreeSet;

use anyhow::{Result, anyhow, bail};
use swf::{PlaceObject, PlaceObjectAction, SwfStr, Tag, TagCode};

use crate::document::{Document, RawTag};
use crate::edit::{encode, is_sprite, sprite_tag};
use crate::geom::{Mat, Tint};
use crate::uses::Uses;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub owner: Option<u16>,
    pub frame: usize,
    pub depth: u16,
}

#[derive(Clone, Debug, Default)]
pub struct Change {
    pub name: Option<String>,
    pub matrix: Option<Mat>,
    pub alpha: Option<f64>,
}

struct Life {
    tags: Vec<usize>,
    removed: Option<usize>,
}

fn is_place(t: &RawTag) -> bool {
    matches!(t.kind(), Some(TagCode::PlaceObject | TagCode::PlaceObject2 | TagCode::PlaceObject3 | TagCode::PlaceObject4))
}

fn depth_of(t: &RawTag, v: u8) -> Option<(u16, bool, bool)> {
    let listed = is_place(t) || matches!(t.kind(), Some(TagCode::RemoveObject | TagCode::RemoveObject2));
    if !listed {
        return None;
    }

    match t.parse(v) {
        Ok(Tag::PlaceObject(p)) => Some((p.depth, matches!(p.action, PlaceObjectAction::Place(_)) || p.class_name.is_some(), false)),
        Ok(Tag::RemoveObject(r)) => Some((r.depth, false, true)),
        _ => None,
    }
}

fn life(tags: &[RawTag], v: u8, spot: &Spot) -> Result<Life> {
    let mut out = Life { tags: Vec::new(), removed: None };
    let mut frame = 0;
    for (i, t) in tags.iter().enumerate() {
        if t.kind() == Some(TagCode::ShowFrame) {
            if frame == spot.frame && out.tags.is_empty() {
                break;
            }

            frame += 1;
            continue;
        }

        let (born, gone) = match depth_of(t, v) {
            Some((d, born, gone)) if d == spot.depth => (born, gone),
            _ => continue,
        };
        if frame > spot.frame && (born || gone) {
            out.removed = gone.then_some(i);
            break;
        }

        if born || gone {
            out.tags.clear();
        }

        if !gone {
            out.tags.push(i);
        }
    }

    match out.tags.is_empty() {
        true => bail!("nothing is placed there"),
        false => Ok(out),
    }
}

fn with_place(tag: &RawTag, v: u8, f: impl for<'a> FnOnce(&mut PlaceObject<'a>)) -> Result<RawTag> {
    match tag.parse(v)? {
        Tag::PlaceObject(mut p) => {
            f(&mut p);
            p.version = p.version.max(2);

            encode(&Tag::PlaceObject(p), v)
        }
        _ => bail!("that tag places nothing"),
    }
}

fn renamed(tag: &RawTag, v: u8, name: &str) -> Result<RawTag> {
    let raw = SwfStr::encoding_for_version(v).encode(name).0.into_owned();
    match tag.parse(v)? {
        Tag::PlaceObject(mut p) => {
            p.name = (!name.is_empty()).then(|| SwfStr::from_bytes(&raw));
            p.version = p.version.max(2);

            encode(&Tag::PlaceObject(p), v)
        }
        _ => bail!("that tag places nothing"),
    }
}

impl Document {
    pub fn list_of(&self, owner: Option<u16>) -> Vec<RawTag> {
        match is_sprite(self, owner) {
            Some(id) => self.char_tag(id).map(RawTag::kids).unwrap_or_default(),
            None => self.tags.clone(),
        }
    }

    pub fn set_list(&mut self, owner: Option<u16>, list: Vec<RawTag>) {
        match is_sprite(self, owner) {
            Some(id) => {
                let at = self.chars[&id].tag;
                self.tags[at] = sprite_tag(&self.tags[at], &list);
            }
            None => self.tags = list,
        }

        self.refresh();
    }

    pub fn move_placed(&mut self, spot: &Spot, by: &Mat) -> Result<()> {
        let v = self.version();
        let mut list = self.list_of(spot.owner);
        let span = life(&list, v, spot)?;
        for (n, i) in span.tags.iter().enumerate() {
            list[*i] = with_place(&list[*i], v, |p| {
                let old = p.matrix.as_ref().map(Mat::from_swf);
                let old = old.or((n == 0).then_some(Mat::IDENTITY));
                p.matrix = old.map(|m| by.then(&m).to_swf());
            })?;
        }

        self.set_list(spot.owner, list);

        Ok(())
    }

    pub fn change_placed(&mut self, spot: &Spot, now: &Mat, c: &Change) -> Result<()> {
        if let Some(m) = &c.matrix {
            let back = now.inverse().ok_or_else(|| anyhow!("this item is squashed flat, so it can't be moved by numbers"))?;
            self.move_placed(spot, &m.then(&back))?;
        }

        let v = self.version();
        let mut list = self.list_of(spot.owner);
        let span = life(&list, v, spot)?;
        if let Some(n) = &c.name {
            let first = span.tags[0];
            list[first] = renamed(&list[first], v, n)?;
        }

        if let Some(a) = c.alpha {
            for (n, i) in span.tags.iter().enumerate() {
                list[*i] = with_place(&list[*i], v, |p| {
                    let mut t = p.color_transform.unwrap_or_default();
                    t.a_multiply = swf::Fixed8::from_f64(a);
                    p.color_transform = (n == 0 || p.color_transform.is_some()).then_some(t);
                })?;
            }
        }

        self.set_list(spot.owner, list);

        Ok(())
    }

    pub fn remove_placed(&mut self, spot: &Spot) -> Result<()> {
        let list = self.list_of(spot.owner);
        let span = life(&list, self.version(), spot)?;
        let gone: BTreeSet<usize> = span.tags.into_iter().chain(span.removed).collect();
        let keep = list.into_iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, t)| t).collect();
        self.set_list(spot.owner, keep);

        Ok(())
    }

    pub fn swap_depths(&mut self, owner: Option<u16>, a: u16, b: u16) -> Result<()> {
        let v = self.version();
        let mut list = self.list_of(owner);
        let other = |d: u16| match d {
            d if d == a => b,
            d if d == b => a,
            d => d,
        };
        for t in &mut list {
            let hit = depth_of(t, v).is_some_and(|(d, ..)| d == a || d == b);
            if !hit {
                continue;
            }

            let next = match t.parse(v)? {
                Tag::PlaceObject(mut p) => {
                    p.depth = other(p.depth);

                    encode(&Tag::PlaceObject(p), v)?
                }
                Tag::RemoveObject(mut r) => {
                    r.depth = other(r.depth);

                    encode(&Tag::RemoveObject(r), v)?
                }
                _ => continue,
            };
            *t = next;
        }

        self.set_list(owner, list);

        Ok(())
    }

    pub fn add_placed(&mut self, owner: Option<u16>, frame: usize, id: u16, matrix: &Mat) -> Result<Spot> {
        self.reachable(owner, id)?;
        let v = self.version();
        let mut list = self.list_of(owner);
        let depth = list.iter().filter_map(|t| depth_of(t, v)).map(|d| d.0).max().unwrap_or(0).checked_add(1).filter(|d| *d < 16384).ok_or_else(|| anyhow!("there is no free layer on top"))?;
        let ends: Vec<usize> = list.iter().enumerate().filter(|(_, t)| t.kind() == Some(TagCode::ShowFrame)).map(|(i, _)| i).collect();
        let at = ends.get(frame).copied().unwrap_or(list.iter().position(|t| t.kind() == Some(TagCode::End)).unwrap_or(list.len()));
        let tag = PlaceObject {
            version: 2,
            action: PlaceObjectAction::Place(id),
            depth,
            matrix: Some(matrix.to_swf()),
            color_transform: None,
            ratio: None,
            name: None,
            clip_depth: None,
            class_name: None,
            filters: None,
            background_color: None,
            blend_mode: None,
            clip_actions: None,
            has_image: false,
            is_bitmap_cached: None,
            is_visible: None,
            amf_data: None,
        };
        list.insert(at, encode(&Tag::PlaceObject(Box::new(tag)), v)?);
        self.set_list(owner, list);

        Ok(Spot { owner, frame, depth })
    }

    fn reachable(&mut self, owner: Option<u16>, id: u16) -> Result<()> {
        let uses = Uses::of(self);
        let mut all = vec![id];
        let mut at = 0;
        while at < all.len() {
            let more: Vec<u16> = uses.needs_of(all[at]).into_iter().filter(|n| !all.contains(n)).collect();
            all.extend(more);
            at += 1;
        }

        let owner = is_sprite(self, owner);
        if owner.is_some_and(|o| all.contains(&o)) {
            bail!("a sprite can't be placed inside itself");
        }

        let limit = match owner {
            Some(o) => self.chars[&o].tag,
            None => self.tags.iter().position(|t| t.kind() == Some(TagCode::ShowFrame)).unwrap_or(self.tags.len()),
        };
        let late: BTreeSet<usize> = all.iter().filter_map(|c| self.chars.get(c)).map(|c| c.tag).filter(|t| *t > limit).collect();
        if late.is_empty() {
            return Ok(());
        }

        let moved: Vec<RawTag> = late.iter().map(|i| self.tags[*i].clone()).collect();
        let mut rest: Vec<RawTag> = self.tags.iter().enumerate().filter(|(i, _)| !late.contains(i)).map(|(_, t)| t.clone()).collect();
        rest.splice(limit..limit, moved);
        self.tags = rest;
        self.refresh();

        Ok(())
    }

    pub fn insert_frame(&mut self, owner: Option<u16>, after: usize) -> Result<()> {
        let mut list = self.list_of(owner);
        let show = list.iter().enumerate().filter(|(_, t)| t.kind() == Some(TagCode::ShowFrame)).map(|(i, _)| i).nth(after);
        let at = show.ok_or_else(|| anyhow!("there is no such frame"))?;
        list.insert(at + 1, RawTag::new(TagCode::ShowFrame as u16, &[]));
        self.set_list(owner, list);

        Ok(())
    }
}

pub fn alpha_of(t: &Tint) -> f64 {
    t.mul[3] as f64
}
