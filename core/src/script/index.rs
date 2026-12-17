use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use swf::avm2::types::{AbcFile, Index, Method};
use swf::{ButtonAction, ButtonActionCondition, ClipEventFlag, PlaceObjectAction, Tag};

use super::ast::Stmt;
use super::avm1::Avm1;
use super::avm2::Abc;
use super::class3::Unit;
use super::relink::relink;
use super::{class2, patch3, pcode2, pcode3, print};
use crate::document::{Document, Kind, RawTag};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    Class { tag: usize, script: usize, item: usize },
    Action { owner: Option<u16>, tag: usize, sub: usize },
}

#[derive(Clone, Debug)]
pub struct Script {
    pub path: String,
    pub spot: Spot,
    pub event: Option<String>,
}

pub struct Scripts {
    pub list: Vec<Script>,
    pub abcs: HashMap<usize, Arc<AbcFile>>,
    pub broken: Vec<String>,
}

struct Finder<'a> {
    doc: &'a Document,
    out: Vec<Script>,
    used: HashMap<String, usize>,
}

fn clean_name(s: &str) -> String {
    s.chars().map(|c| match c {
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'..='\x1f' => '_',
        c => c,
    }).collect()
}

pub fn char_label(doc: &Document, id: u16) -> String {
    let c = doc.chars.get(&id);
    let kind = c.map(|c| c.kind.label()).unwrap_or("character");
    match c.and_then(|c| c.name.as_ref()) {
        Some(n) => format!("{kind}_{id}_{}", clean_name(n)),
        None => format!("{kind}_{id}"),
    }
}

fn clip_event(flags: ClipEventFlag) -> String {
    let on: Vec<String> = flags.iter_names().map(|(n, _)| camel(n)).collect();
    let press = ["press", "release", "releaseOutside", "rollOver", "rollOut", "dragOver", "dragOut", "keyPress"];

    match on.iter().any(|n| press.contains(&n.as_str())) {
        true => format!("on({})", on.join(", ")),
        false => format!("onClipEvent({})", on.join(", ")),
    }
}

fn camel(s: &str) -> String {
    let mut out = String::new();
    for (i, w) in s.split('_').enumerate() {
        let low = w.to_lowercase();
        match i {
            0 => out.push_str(&low),
            _ => out.push_str(&(low[..1].to_uppercase() + &low[1..])),
        }
    }

    out
}

fn key_name(code: u16) -> String {
    let known = match code {
        1 => "<Left>",
        2 => "<Right>",
        3 => "<Home>",
        4 => "<End>",
        5 => "<Insert>",
        6 => "<Delete>",
        8 => "<Backspace>",
        13 => "<Enter>",
        14 => "<Up>",
        15 => "<Down>",
        16 => "<PageUp>",
        17 => "<PageDown>",
        18 => "<Tab>",
        19 => "<Escape>",
        32 => "<Space>",
        _ => "",
    };

    match (known, u8::try_from(code)) {
        ("", Ok(c)) => format!("keyPress \"{}\"", c as char),
        _ => format!("keyPress \"{known}\""),
    }
}

fn button_event(a: &ButtonAction) -> String {
    let names = [
        (ButtonActionCondition::OVER_UP_TO_OVER_DOWN, "press"),
        (ButtonActionCondition::OVER_DOWN_TO_OVER_UP, "release"),
        (ButtonActionCondition::OUT_DOWN_TO_IDLE, "releaseOutside"),
        (ButtonActionCondition::IDLE_TO_OVER_UP, "rollOver"),
        (ButtonActionCondition::OVER_UP_TO_IDLE, "rollOut"),
        (ButtonActionCondition::OUT_DOWN_TO_OVER_DOWN, "dragOver"),
        (ButtonActionCondition::OVER_DOWN_TO_OUT_DOWN, "dragOut"),
    ];
    let mut on: Vec<String> = names.iter().filter(|(f, _)| a.conditions.contains(*f)).map(|(_, n)| n.to_string()).collect();
    on.extend(a.key_press().map(|k| key_name(k.get() as u16)));

    format!("on({})", on.join(", "))
}

impl Finder<'_> {
    fn timeline(&mut self, owner: Option<u16>, tags: &[RawTag], base: &str) {
        let mut frame = 1;
        let mut count = HashMap::new();
        for (i, tag) in tags.iter().enumerate() {
            match tag.kind() {
                Some(swf::TagCode::ShowFrame) => frame += 1,
                Some(swf::TagCode::DoAction) => {
                    let n = count.entry(frame).or_insert(0);
                    *n += 1;
                    let tail = match *n {
                        1 => String::new(),
                        n => format!("_{n}"),
                    };
                    self.push(format!("{base}frame_{frame}/DoAction{tail}"), owner, i, 0, None);
                }
                Some(swf::TagCode::PlaceObject2 | swf::TagCode::PlaceObject3 | swf::TagCode::PlaceObject4) => self.place(owner, i, tag, &format!("{base}frame_{frame}")),
                _ => {}
            }
        }
    }

    fn place(&mut self, owner: Option<u16>, i: usize, tag: &RawTag, base: &str) {
        let p = match tag.parse(self.doc.version()) {
            Ok(Tag::PlaceObject(p)) => p,
            _ => return,
        };
        let target = match (p.name, p.action) {
            (Some(n), _) => clean_name(&self.doc.text(n)),
            (None, PlaceObjectAction::Place(id) | PlaceObjectAction::Replace(id)) => char_label(self.doc, id),
            _ => format!("depth_{}", p.depth),
        };
        let records: Vec<_> = p.clip_actions.iter().flat_map(|c| &c.records).collect();
        if records.is_empty() {
            return;
        }

        let home = self.unique(format!("{base}/{target}"));
        for (k, a) in records.iter().enumerate() {
            let event = clip_event(a.events);
            self.push(format!("{home}/{event}"), owner, i, k, Some(event));
        }
    }

    fn unique(&mut self, path: String) -> String {
        let n = self.used.entry(path.clone()).or_insert(0);
        *n += 1;
        if *n == 1 {
            return path;
        }

        let next = format!("{path}_{n}");

        self.unique(next)
    }

    fn push(&mut self, path: String, owner: Option<u16>, tag: usize, sub: usize, event: Option<String>) {
        let path = self.unique(path);
        self.out.push(Script { path, spot: Spot::Action { owner, tag, sub }, event });
    }

    fn button(&mut self, id: u16) {
        let base = char_label(self.doc, id);
        let at = self.doc.chars[&id].tag;
        match self.doc.parse_char(id) {
            Some(Tag::DefineButton2(b)) => {
                for (k, a) in b.actions.iter().enumerate() {
                    let event = button_event(a);
                    self.push(format!("{base}/{event}"), Some(id), at, k, Some(event));
                }
            }
            Some(Tag::DefineButton(b)) if !b.actions.is_empty() => {
                for k in 0..b.actions.len() {
                    self.push(format!("{base}/on(release)"), Some(id), at, k, Some("on(release)".into()));
                }
            }
            _ => {}
        }
    }
}

impl Scripts {
    pub fn of(doc: &Document) -> Scripts {
        let mut abcs = HashMap::new();
        let mut broken = Vec::new();
        let mut f = Finder { doc, out: Vec::new(), used: HashMap::new() };
        for (i, tag) in doc.tags.iter().enumerate() {
            match tag.parse(doc.version()) {
                Ok(Tag::DoAbc(d)) => {
                    f.out.extend(load(d, i, &mut abcs, &mut broken));
                }
                Ok(Tag::DoAbc2(d)) => f.out.extend(load(d.data, i, &mut abcs, &mut broken)),
                Ok(Tag::DoInitAction { id, .. }) => {
                    let path = match doc.names.get(&id).and_then(|n| n.strip_prefix("__Packages.")) {
                        Some(p) => p.replace('.', "/"),
                        None => format!("{}/DoInitAction", char_label(doc, id)),
                    };
                    f.push(path, None, i, 0, None);
                }
                _ => {}
            }
        }

        f.timeline(None, &doc.tags, "");
        for c in doc.chars.values() {
            match c.kind {
                Kind::Sprite => f.timeline(Some(c.id), &doc.tags[c.tag].kids(), &format!("{}/", char_label(doc, c.id))),
                Kind::Button => f.button(c.id),
                _ => {}
            }
        }

        Scripts { list: f.out, abcs, broken }
    }

    pub fn abc(&self, tag: usize) -> Option<Abc> {
        self.abcs.get(&tag).cloned().map(Abc::of)
    }

    pub fn source(&self, doc: &Document, s: &Script) -> Result<String> {
        match &s.spot {
            Spot::Class { tag, script, item } => {
                let abc = self.abc(*tag).ok_or_else(|| anyhow!("the bytecode of this class could not be read"))?;

                Ok(abc.source(&unit(s, *script, *item)))
            }
            Spot::Action { .. } => action_source(doc, s),
        }
    }

    pub fn patched(&self, doc: &Document, s: &Script, text: &str, force: bool) -> Result<AbcFile> {
        let (tag, script, item) = match &s.spot {
            Spot::Class { tag, script, item } => (*tag, *script, *item),
            _ => bail!("this is not a class"),
        };
        let abc = self.abc(tag).ok_or_else(|| anyhow!("the bytecode of this class could not be read"))?;
        let known = self.list.iter().filter(|s| matches!(s.spot, Spot::Class { .. })).map(|s| s.path.replace('/', ".")).collect();
        let old = self.source(doc, s)?;

        patch3::apply(&abc, &unit(s, script, item), &old, text, &known, force)
    }

    pub fn reprint_class(&self, s: &Script, file: &AbcFile) -> String {
        match &s.spot {
            Spot::Class { script, item, .. } => Abc::of(std::sync::Arc::new(file.clone())).source(&unit(s, *script, *item)),
            _ => String::new(),
        }
    }

    pub fn reprint(&self, doc: &Document, s: &Script, data: &[u8]) -> String {
        action_text(doc, s, data)
    }

    pub fn pcode(&self, doc: &Document, s: &Script) -> Result<Vec<(String, Option<Index<Method>>, String)>> {
        match &s.spot {
            Spot::Class { tag, script, item } => {
                let abc = self.abc(*tag).ok_or_else(|| anyhow!("the bytecode of this class could not be read"))?;

                Ok(abc.methods_of(&unit(s, *script, *item)).into_iter().map(|(n, m)| (n, Some(m), pcode3::disassemble(&abc, m))).collect())
            }
            Spot::Action { .. } => Ok(vec![(String::new(), None, pcode2::disassemble(doc.version(), &action_bytes(doc, &s.spot)?))]),
        }
    }
}

fn unit(s: &Script, script: usize, item: usize) -> Unit {
    Unit { path: s.path.replace('/', "."), script, item }
}

fn load(data: &[u8], tag: usize, abcs: &mut HashMap<usize, Arc<AbcFile>>, broken: &mut Vec<String>) -> Vec<Script> {
    let abc = match Abc::parse(data) {
        Ok(a) => a,
        Err(e) => {
            broken.push(format!("tag {tag}: {e}"));
            return Vec::new();
        }
    };
    let list = abc.units().into_iter().map(|u| Script { path: u.path.replace('.', "/"), spot: Spot::Class { tag, script: u.script, item: u.item }, event: None }).collect();
    abcs.insert(tag, abc.file);

    list
}

pub fn host(doc: &Document, owner: Option<u16>, tag: usize) -> Option<RawTag> {
    match owner.filter(|id| doc.chars.get(id).is_some_and(|c| c.kind == Kind::Sprite)) {
        Some(id) => doc.char_tag(id)?.kids().get(tag).cloned(),
        None => doc.tags.get(tag).cloned(),
    }
}

pub fn action_bytes(doc: &Document, spot: &Spot) -> Result<Vec<u8>> {
    action_code(doc, spot).map(|c| c.0)
}

pub fn action_code(doc: &Document, spot: &Spot) -> Result<(Vec<u8>, bool)> {
    let (owner, tag, sub) = match spot {
        Spot::Action { owner, tag, sub } => (*owner, *tag, *sub),
        Spot::Class { .. } => return Err(anyhow!("not an ActionScript 1/2 script")),
    };
    let raw = host(doc, owner, tag).ok_or_else(|| anyhow!("that tag is gone"))?;
    let made = raw.parse(doc.version())?;
    let found = match &made {
        Tag::DoAction(d) | Tag::DoInitAction { action_data: d, .. } => Some(*d),
        Tag::PlaceObject(p) => p.clip_actions.iter().flat_map(|c| &c.records).nth(sub).map(|a| a.action_data),
        Tag::DefineButton(b) => b.actions.get(sub).map(|a| a.action_data),
        Tag::DefineButton2(b) => b.actions.get(sub).map(|a| a.action_data),
        _ => None,
    };
    let data = found.ok_or_else(|| anyhow!("no actions in that tag"))?;
    let whole = raw.around(data).and_then(|(file, at)| relink(file, at, data.len()));
    let moved = whole.is_some();

    Ok((whole.unwrap_or_else(|| data.to_vec()), moved))
}

fn action_source(doc: &Document, s: &Script) -> Result<String> {
    Ok(action_text(doc, s, &action_bytes(doc, &s.spot)?))
}

fn action_text(doc: &Document, s: &Script, data: &[u8]) -> String {
    let body: Vec<Stmt> = Avm1::new(doc.version()).decompile(data);
    if let Some(event) = &s.event {
        let inner = print::source(&body);
        let lines: String = inner.lines().map(|l| match l.is_empty() {
            true => "\n".to_string(),
            false => format!("    {l}\n"),
        }).collect();
        return format!("{event} {{\n{lines}}}\n");
    }

    let linkage = match &s.spot {
        Spot::Action { owner: None, tag, .. } => match doc.tags[*tag].parse(doc.version()) {
            Ok(Tag::DoInitAction { id, .. }) => doc.names.get(&id).cloned(),
            _ => None,
        },
        _ => None,
    };

    class2::script(linkage.as_deref(), body)
}
