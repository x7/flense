use std::collections::{BTreeMap, BTreeSet};

use swf::{ButtonSound, FillStyle, ShapeRecord, ShapeStyles, Tag, TagCode};

use crate::document::{Document, RawTag};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum User {
    Stage,
    Char(u16),
}

#[derive(Clone, Default)]
pub struct Uses {
    pub needs: BTreeMap<User, BTreeSet<u16>>,
    pub users: BTreeMap<u16, BTreeSet<User>>,
}

fn fill_id(f: &FillStyle, out: &mut BTreeSet<u16>) {
    if let FillStyle::Bitmap { id, .. } = f
        && *id != u16::MAX
    {
        out.insert(*id);
    }
}

fn style_ids(s: &ShapeStyles, out: &mut BTreeSet<u16>) {
    s.fill_styles.iter().for_each(|f| fill_id(f, out));
    s.line_styles.iter().for_each(|l| fill_id(l.fill_style(), out));
}

pub fn placed_id(tag: &RawTag, version: u8) -> Option<u16> {
    match tag.parse(version) {
        Ok(Tag::PlaceObject(p)) => match p.action {
            swf::PlaceObjectAction::Place(id) | swf::PlaceObjectAction::Replace(id) => Some(id),
            _ => None,
        },
        Ok(Tag::StartSound(s)) => Some(s.id),
        _ => None,
    }
}

fn timeline_ids(tags: &[RawTag], version: u8, out: &mut BTreeSet<u16>) {
    let shown = [TagCode::PlaceObject, TagCode::PlaceObject2, TagCode::PlaceObject3, TagCode::PlaceObject4, TagCode::StartSound];
    out.extend(tags.iter().filter(|t| t.kind().is_some_and(|k| shown.contains(&k))).filter_map(|t| placed_id(t, version)));
}

pub fn ids_in(tag: &RawTag, version: u8) -> BTreeSet<u16> {
    let mut out = BTreeSet::new();
    if tag.kind() == Some(TagCode::DefineSprite) {
        timeline_ids(&tag.kids(), version, &mut out);

        return out;
    }

    match tag.parse(version) {
        Ok(Tag::DefineShape(s)) => {
            style_ids(&s.styles, &mut out);
            for r in &s.shape {
                if let ShapeRecord::StyleChange(c) = r {
                    c.new_styles.iter().for_each(|n| style_ids(n, &mut out));
                }
            }
        }
        Ok(Tag::DefineMorphShape(m)) => m.start.fill_styles.iter().chain(&m.end.fill_styles).for_each(|f| fill_id(f, &mut out)),
        Ok(Tag::DefineText(t) | Tag::DefineText2(t)) => out.extend(t.records.iter().filter_map(|r| r.font_id)),
        Ok(Tag::DefineEditText(t)) => out.extend(t.font_id()),
        Ok(Tag::DefineButton(b) | Tag::DefineButton2(b)) => out.extend(b.records.iter().map(|r| r.id)),
        _ => {}
    }

    out
}

fn sound_ids(tag: &RawTag, version: u8) -> Vec<u16> {
    let first = |s: &Option<ButtonSound>| s.as_ref().map(|s| s.0).filter(|id| *id != 0);
    match tag.parse(version) {
        Ok(Tag::DefineButtonSound(b)) => [&b.over_to_up_sound, &b.up_to_over_sound, &b.over_to_down_sound, &b.down_to_over_sound].into_iter().filter_map(first).collect(),
        _ => Vec::new(),
    }
}

impl Uses {
    pub fn of(doc: &Document) -> Uses {
        let v = doc.version();
        let mut needs: BTreeMap<User, BTreeSet<u16>> = BTreeMap::new();
        timeline_ids(&doc.tags, v, needs.entry(User::Stage).or_default());
        for c in doc.chars.values() {
            needs.insert(User::Char(c.id), ids_in(&doc.tags[c.tag], v));
        }

        for t in doc.tags.iter().filter(|t| t.kind() == Some(TagCode::DefineButtonSound)) {
            if let Some(id) = t.lead_id() {
                needs.entry(User::Char(id)).or_default().extend(sound_ids(t, v));
            }
        }

        let mut users: BTreeMap<u16, BTreeSet<User>> = BTreeMap::new();
        for (who, list) in &needs {
            list.iter().for_each(|id| {
                users.entry(*id).or_default().insert(*who);
            });
        }

        Uses { needs, users }
    }

    pub fn needed_by(&self, id: u16) -> Vec<User> {
        self.users.get(&id).map(|s| s.iter().copied().collect()).unwrap_or_default()
    }

    pub fn needs_of(&self, id: u16) -> Vec<u16> {
        self.needs.get(&User::Char(id)).map(|s| s.iter().copied().collect()).unwrap_or_default()
    }

    pub fn only_for(&self, doc: &Document, start: &[u16]) -> BTreeSet<u16> {
        let mut gone: BTreeSet<u16> = start.iter().copied().collect();
        let mut queue = start.to_vec();
        while let Some(id) = queue.pop() {
            for n in self.needs_of(id) {
                let alone = self.needed_by(n).iter().all(|u| matches!(u, User::Char(c) if gone.contains(c)));
                if alone && !doc.names.contains_key(&n) && gone.insert(n) {
                    queue.push(n);
                }
            }
        }

        gone
    }

    pub fn unused(&self, doc: &Document) -> Vec<u16> {
        doc.chars.keys().copied().filter(|id| !self.users.contains_key(id) && !doc.names.contains_key(id)).collect()
    }
}
