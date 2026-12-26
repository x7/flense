use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use rayon::prelude::*;
use swf::avm2::types::{AbcFile, Index, Method, Multiname, Namespace};
use swf::avm2::write::Writer;
use swf::{Color, SwfStr, Tag, TagCode};

use crate::document::{Document, Kind, RawTag};
use crate::classes::path_of;
use crate::export::batch;
use crate::render::Stage;
use crate::script::parse::parse;
use crate::script::avm1::Avm1;
use crate::script::compile2::Casts;
use crate::script::index::{Script, Scripts, Spot, action_bytes, host};
use crate::script::print::is_ident;
use crate::script::{compile2, pcode2, pcode3};
use crate::uses::{Uses, placed_id};

pub fn encode(tag: &Tag, version: u8) -> Result<RawTag> {
    let mut out = Vec::new();
    swf::write::write_tag(tag, version, &mut out).map_err(|e| anyhow!("writing the tag: {e}"))?;
    let head = u16::from_le_bytes([out[0], out[1]]);
    let at = match head & 0x3f {
        0x3f => 6,
        _ => 2,
    };

    Ok(RawTag::new(head >> 6, &out[at..]))
}

pub fn sprite_tag(old: &RawTag, kids: &[RawTag]) -> RawTag {
    let frames = kids.iter().filter(|t| t.kind() == Some(TagCode::ShowFrame)).count() as u16;
    let mut body = old.body()[..2].to_vec();
    body.extend(frames.to_le_bytes());
    kids.iter().for_each(|k| body.extend(k.full()));

    RawTag::new(old.code, &body)
}

pub fn is_sprite(doc: &Document, owner: Option<u16>) -> Option<u16> {
    owner.filter(|id| doc.chars.get(id).is_some_and(|c| c.kind == Kind::Sprite))
}

pub fn abc_bytes(file: &AbcFile) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    Writer::new(&mut out).write(file.clone()).map_err(|e| anyhow!("writing the bytecode: {e}"))?;

    Ok(out)
}

impl Document {
    pub fn put_tag(&mut self, owner: Option<u16>, at: usize, tag: Option<RawTag>) -> Result<()> {
        let id = match is_sprite(self, owner) {
            Some(id) => id,
            None => {
                if at >= self.tags.len() {
                    bail!("that tag is gone");
                }

                match tag {
                    Some(t) => self.tags[at] = t,
                    None => {
                        self.tags.remove(at);
                    }
                }

                self.refresh();

                return Ok(());
            }
        };
        let slot = self.chars[&id].tag;
        let mut kids = self.tags[slot].kids();
        if at >= kids.len() {
            bail!("that tag is gone");
        }

        match tag {
            Some(t) => kids[at] = t,
            None => {
                kids.remove(at);
            }
        }

        self.tags[slot] = sprite_tag(&self.tags[slot], &kids);
        self.refresh();

        Ok(())
    }

    pub fn insert_tag(&mut self, owner: Option<u16>, at: usize, tag: RawTag) {
        match is_sprite(self, owner) {
            None => {
                let at = at.min(self.tags.len());
                self.tags.insert(at, tag);
            }
            Some(id) => {
                let slot = self.chars[&id].tag;
                let mut kids = self.tags[slot].kids();
                kids.insert(at.min(kids.len()), tag);
                self.tags[slot] = sprite_tag(&self.tags[slot], &kids);
            }
        }

        self.refresh();
    }

    pub fn move_tag(&mut self, owner: Option<u16>, at: usize, to: usize) -> Result<()> {
        let list = match is_sprite(self, owner) {
            Some(id) => self.char_tag(id).map(|t| t.kids()).unwrap_or_default(),
            None => self.tags.clone(),
        };
        let tag = list.get(at).cloned().ok_or_else(|| anyhow!("that tag is gone"))?;
        if to >= list.len() {
            bail!("it is already at the end");
        }

        self.put_tag(owner, at, None)?;
        self.insert_tag(owner, to, tag);

        Ok(())
    }

    pub fn refresh(&mut self) {
        self.reindex();
        self.header.num_frames = self.tags.iter().filter(|t| t.kind() == Some(TagCode::ShowFrame)).count() as u16;
        self.raw_len = self.tags.iter().map(|t| t.full().len()).sum();
        let found = self.find(TagCode::SetBackgroundColor).cloned();
        if let Some(Tag::SetBackgroundColor(c)) = found.as_ref().and_then(|t| t.parse(self.version()).ok()) {
            self.background = Some(c);
        }
    }

    pub fn free_id(&self) -> Result<u16> {
        (1..u16::MAX).find(|id| !self.chars.contains_key(id)).ok_or_else(|| anyhow!("every character id is taken"))
    }

    pub fn swap_char(&mut self, id: u16, tag: RawTag) -> Result<()> {
        let at = self.chars.get(&id).ok_or_else(|| anyhow!("no character {id}"))?.tag;
        self.tags[at] = tag;
        self.refresh();

        Ok(())
    }

    pub fn set_background(&mut self, c: Color) -> Result<()> {
        let tag = encode(&Tag::SetBackgroundColor(c), self.version())?;
        let at = self.tags.iter().position(|t| t.kind() == Some(TagCode::SetBackgroundColor));
        match at {
            Some(i) => self.tags[i] = tag,
            None => {
                let first = self.tags.first().is_some_and(|t| t.kind() == Some(TagCode::FileAttributes)) as usize;
                self.tags.insert(first, tag);
            }
        }

        self.refresh();

        Ok(())
    }

    pub fn remove_chars(&mut self, ids: &BTreeSet<u16>) -> Result<()> {
        let v = self.version();
        let gone = |t: &RawTag| placed_id(t, v).is_some_and(|id| ids.contains(&id));
        let mut out = Vec::with_capacity(self.tags.len());
        for t in &self.tags {
            let owned = owned_id(t).is_some_and(|id| ids.contains(&id));
            if owned || gone(t) {
                continue;
            }

            let kids = t.kids();
            if kids.iter().any(gone) {
                let keep: Vec<RawTag> = kids.into_iter().filter(|k| !gone(k)).collect();
                out.push(sprite_tag(t, &keep));
                continue;
            }

            out.push(self.trim_names(t, ids)?);
        }

        self.tags = out;
        self.refresh();

        Ok(())
    }

    fn trim_names(&self, t: &RawTag, ids: &BTreeSet<u16>) -> Result<RawTag> {
        let listed = matches!(t.kind(), Some(TagCode::ExportAssets | TagCode::SymbolClass));
        if !listed {
            return Ok(t.clone());
        }

        match t.parse(self.version())? {
            Tag::ExportAssets(mut list) if list.iter().any(|a| ids.contains(&a.id)) => {
                list.retain(|a| !ids.contains(&a.id));
                encode(&Tag::ExportAssets(list), self.version())
            }
            Tag::SymbolClass(mut list) if list.iter().any(|a| ids.contains(&a.id)) => {
                list.retain(|a| !ids.contains(&a.id));
                encode(&Tag::SymbolClass(list), self.version())
            }
            _ => Ok(t.clone()),
        }
    }

    pub fn remove_unused(&mut self) -> Result<usize> {
        let mut total = 0;
        loop {
            let list: BTreeSet<u16> = Uses::of(self).unused(self).into_iter().filter(|id| self.chars[id].kind != Kind::Font).collect();
            if list.is_empty() {
                return Ok(total);
            }

            total += list.len();
            self.remove_chars(&list)?;
        }
    }

    pub fn set_name(&mut self, id: u16, new: &str) -> Result<()> {
        if self.as3 {
            return self.link_class(id, new);
        }

        let v = self.version();
        for i in 0..self.tags.len() {
            let tag = self.tags[i].clone();
            let made = match tag.parse(v) {
                Ok(Tag::ExportAssets(mut list)) if list.iter().any(|a| a.id == id) => {
                    list.iter_mut().filter(|a| a.id == id).for_each(|a| a.name = SwfStr::from_utf8_str(new));
                    Some(encode(&Tag::ExportAssets(list), v)?)
                }
                _ => None,
            };
            if let Some(t) = made {
                self.tags[i] = t;
                self.refresh();

                return Ok(());
            }
        }

        let tag = encode(&Tag::ExportAssets(vec![swf::ExportedAsset { id, name: SwfStr::from_utf8_str(new) }]), v)?;
        let at = self.chars.get(&id).ok_or_else(|| anyhow!("no character {id}"))?.tag + 1;
        self.insert_tag(None, at, tag);

        Ok(())
    }

    pub fn put_actions(&mut self, spot: &Spot, data: &[u8]) -> Result<()> {
        let (owner, at, sub) = match spot {
            Spot::Action { owner, tag, sub } => (*owner, *tag, *sub),
            Spot::Class { .. } => bail!("not an ActionScript 1/2 script"),
        };
        let v = self.version();
        let raw = host(self, owner, at).ok_or_else(|| anyhow!("that tag is gone"))?;
        let made = match raw.parse(v)? {
            Tag::DoAction(_) => RawTag::new(raw.code, data),
            Tag::DoInitAction { .. } => RawTag::new(raw.code, &[&raw.body()[..2], data].concat()),
            Tag::PlaceObject(mut p) => {
                let slot = p.clip_actions.iter_mut().flat_map(|c| &mut c.records).nth(sub).ok_or_else(|| anyhow!("no such handler"))?;
                slot.action_data = data;
                encode(&Tag::PlaceObject(p), v)?
            }
            Tag::DefineButton(mut b) => {
                b.actions.get_mut(sub).ok_or_else(|| anyhow!("no such handler"))?.action_data = data;
                encode(&Tag::DefineButton(b), v)?
            }
            Tag::DefineButton2(mut b) => {
                b.actions.get_mut(sub).ok_or_else(|| anyhow!("no such handler"))?.action_data = data;
                encode(&Tag::DefineButton2(b), v)?
            }
            _ => bail!("no actions in that tag"),
        };

        self.put_tag(owner, at, Some(made))
    }

    pub fn put_source(&mut self, scripts: &Scripts, s: &Script, text: &str) -> Result<()> {
        if let Spot::Class { tag, .. } = &s.spot {
            let now = s.path.replace('/', ".");
            let old = path_of(&parse(&scripts.source(self, s)?)?);
            if let (Some(next), true) = (path_of(&parse(text)?).filter(|n| *n != now), old.as_ref() == Some(&now)) {
                return self.move_class(scripts, &now, &next, text);
            }

            let file = scripts.patched(self, s, text, false)?;

            return self.put_abc(*tag, &file);
        }

        let data = self.compile2(Some(&s.spot), text)?;

        self.put_actions(&s.spot, &data)
    }

    pub fn compile2(&self, spot: Option<&Spot>, text: &str) -> Result<Vec<u8>> {
        let classes = self.names.values().filter_map(|n| n.strip_prefix("__Packages.")).map(String::from).collect();
        let mut old = match spot {
            Some(s) => Avm1::new(self.version()).decompile(&action_bytes(self, s)?),
            None => Vec::new(),
        };

        compile2::compile_with(self.version(), text, Casts::new(classes, &mut old))
    }

    pub fn put_pcode(&mut self, scripts: &Scripts, s: &Script, method: Option<Index<Method>>, text: &str) -> Result<()> {
        match (&s.spot, method) {
            (Spot::Class { tag, .. }, Some(m)) => {
                let file = scripts.abcs.get(tag).ok_or_else(|| anyhow!("the bytecode of this class could not be read"))?;
                let mut file = (**file).clone();
                pcode3::assemble(&mut file, m, text)?;

                self.put_abc(*tag, &file)
            }
            (Spot::Class { .. }, None) => bail!("pick a method first"),
            _ => {
                let data = pcode2::assemble(self.version(), text)?;

                self.put_actions(&s.spot, &data)
            }
        }
    }

    pub fn put_abc(&mut self, at: usize, file: &AbcFile) -> Result<()> {
        let data = abc_bytes(file)?;
        let old = self.tags.get(at).ok_or_else(|| anyhow!("that tag is gone"))?;
        let lead = match old.kind() {
            Some(TagCode::DoAbc2) => 5 + old.body()[4..].iter().position(|b| *b == 0).unwrap_or(0),
            _ => 0,
        };
        let body = [&old.body()[..lead], &data].concat();

        self.put_tag(None, at, Some(RawTag::new(old.code, &body)))
    }

    pub fn fix_names(&mut self, scripts: &Scripts) -> Result<usize> {
        match self.as3 {
            true => self.fix_classes(scripts),
            false => self.fix_variables(scripts),
        }
    }

    fn fix_classes(&mut self, scripts: &Scripts) -> Result<usize> {
        let mut map: BTreeMap<Vec<u8>, String> = BTreeMap::new();
        let mut files: Vec<(usize, AbcFile)> = scripts.abcs.iter().map(|(t, f)| (*t, (**f).clone())).collect();
        files.sort_by_key(|f| f.0);
        for (_, f) in &mut files {
            rename_pool(f, &mut map);
        }

        if map.is_empty() {
            return Ok(0);
        }

        for (tag, f) in &files {
            self.put_abc(*tag, f)?;
        }

        for i in 0..self.tags.len() {
            let tag = self.tags[i].clone();
            if let Ok(Tag::SymbolClass(list)) = tag.parse(self.version()) {
                let names: Vec<String> = list.iter().map(|l| fixed_path(l.class_name.as_bytes(), &map)).collect();
                let next = list.iter().zip(&names).map(|(l, n)| swf::SymbolClassLink { id: l.id, class_name: SwfStr::from_utf8_str(n) }).collect();
                self.tags[i] = encode(&Tag::SymbolClass(next), self.version())?;
            }
        }

        self.refresh();

        Ok(map.len())
    }

    fn fix_variables(&mut self, scripts: &Scripts) -> Result<usize> {
        let mut map: HashMap<String, String> = HashMap::new();
        let mut made = Vec::new();
        for s in &scripts.list {
            let data = crate::script::index::action_bytes(self, &s.spot)?;
            let code = pcode2::disassemble(self.version(), &data);
            let next = pcode2::rename(&code, &mut |n| {
                let odd = !n.is_empty() && n.chars().all(|c| c.is_control() || ('\u{80}'..='\u{bf}').contains(&c) || c == '\u{fffd}');
                if !odd {
                    return None;
                }

                let count = map.len() + 1;

                Some(map.entry(n.to_string()).or_insert_with(|| format!("name_{count}")).clone())
            });
            if next != code {
                made.push((s.spot.clone(), pcode2::assemble(self.version(), &next)?));
            }
        }

        for (spot, data) in made {
            self.put_actions(&spot, &data)?;
        }

        Ok(map.len())
    }

    pub fn save(&self, path: &Path, compression: swf::Compression) -> Result<()> {
        let movie = self.to_bytes(compression)?;
        let packed = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swc"));
        let data = match self.pack.as_ref().filter(|_| packed) {
            Some(p) => p.with(&movie)?,
            None => movie,
        };
        let part = path.with_extension("swf.part");
        std::fs::write(&part, data)?;
        std::fs::rename(&part, path)?;

        Ok(())
    }
}

fn owned_id(t: &RawTag) -> Option<u16> {
    let own = [
        TagCode::DefineScalingGrid,
        TagCode::DefineButtonCxform,
        TagCode::DefineButtonSound,
        TagCode::DefineFontAlignZones,
        TagCode::DefineFontName,
        TagCode::DefineFontInfo,
        TagCode::DefineFontInfo2,
        TagCode::CsmTextSettings,
        TagCode::DoInitAction,
        TagCode::VideoFrame,
        TagCode::NameCharacter,
    ];
    let hit = t.defines() || t.kind().is_some_and(|k| own.contains(&k));

    t.lead_id().filter(|_| hit)
}

const WORDS: [&str; 42] = [
    "as", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do", "else", "extends", "false", "finally", "for", "function", "if", "implements", "import", "in", "instanceof", "interface", "internal", "is", "native",
    "new", "null", "package", "private", "protected", "public", "return", "super", "switch", "this", "throw", "true", "try", "typeof", "use", "var", "while",
];

pub fn is_clean(s: &str) -> bool {
    is_ident(s) && !WORDS.contains(&s) && s.chars().all(|c| !matches!(c, '\u{80}'..='\u{bf}' | '\u{fffd}'))
}

fn fixed_path(raw: &[u8], map: &BTreeMap<Vec<u8>, String>) -> String {
    if let Some(n) = map.get(raw) {
        return n.clone();
    }

    let full = String::from_utf8_lossy(raw).into_owned();
    let (pack, last) = match full.rsplit_once('.') {
        Some((p, l)) => (map.get(p.as_bytes()).cloned().unwrap_or(p.to_string()), l.to_string()),
        None => (String::new(), full.clone()),
    };
    let last = map.get(last.as_bytes()).cloned().unwrap_or(last);

    match pack.is_empty() {
        true => last,
        false => format!("{pack}.{last}"),
    }
}

fn rename_pool(f: &mut AbcFile, map: &mut BTreeMap<Vec<u8>, String>) {
    let mut seen: HashMap<u32, u32> = HashMap::new();
    let pool = &mut f.constant_pool;
    let strings = &mut pool.strings;
    let mut swap = |i: &mut Index<String>, packages: bool| {
        let at = i.as_u30();
        if at == 0 {
            return;
        }

        if let Some(n) = seen.get(&at) {
            *i = Index::new(*n);
            return;
        }

        let raw = strings[at as usize - 1].clone();
        let text = String::from_utf8_lossy(&raw).into_owned();
        let fine = match packages {
            true => text.is_empty() || text.contains(':') || text.contains('/') || text.split('.').all(is_clean),
            false => is_clean(&text) || text.is_empty() || text == "*" || text.contains(':'),
        };
        if fine {
            return;
        }

        let count = map.len() + 1;
        let word = match packages {
            true => "package",
            false => "name",
        };
        let new = map.entry(raw).or_insert_with(|| format!("{word}_{count}")).clone();
        strings.push(new.into_bytes());
        let next = strings.len() as u32;
        seen.insert(at, next);
        *i = Index::new(next);
    };
    for n in &mut pool.namespaces {
        if let Namespace::Package(i) | Namespace::PackageInternal(i) = n {
            swap(i, true);
        }
    }

    for m in &mut pool.multinames {
        match m {
            Multiname::QName { name, .. } | Multiname::QNameA { name, .. } | Multiname::RTQName { name } | Multiname::RTQNameA { name } | Multiname::Multiname { name, .. } | Multiname::MultinameA { name, .. } => swap(name, false),
            _ => {}
        }
    }
}

pub fn replaceable(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Image => &["png", "jpg", "jpeg", "gif", "bmp", "webp"],
        Kind::Sound => &["mp3", "wav", "ogg", "flac"],
        Kind::Shape => &["svg", "png", "jpg", "jpeg", "gif", "bmp", "webp"],
        Kind::Font => &["ttf", "otf"],
        Kind::Text | Kind::EditText => &["txt"],
        Kind::Binary => &["*"],
        _ => &[],
    }
}

pub fn replace(doc: &mut Document, id: u16, path: &Path) -> Result<()> {
    let data = std::fs::read(path)?;
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();

    replace_with(doc, id, &data, &ext)
}

pub fn replace_with(doc: &mut Document, id: u16, data: &[u8], ext: &str) -> Result<()> {
    let kind = doc.chars.get(&id).ok_or_else(|| anyhow!("no character {id}"))?.kind;
    match kind {
        Kind::Image => doc.swap_char(id, crate::import::image(id, data, doc.version())?),
        Kind::Sound => doc.swap_char(id, crate::import::sound(id, data, doc.version())?),
        Kind::Shape if ext == "svg" => {
            for tag in crate::import::svg(doc, id, &String::from_utf8_lossy(data))? {
                match tag.lead_id() == Some(id) {
                    true => doc.swap_char(id, tag)?,
                    false => doc.insert_tag(None, doc.chars[&id].tag, tag),
                }
            }

            Ok(())
        }
        Kind::Shape => crate::import::picture_shape(doc, id, data),
        Kind::Font => {
            let tag = crate::import::font(doc, id, data, "")?;
            doc.swap_char(id, tag)?;
            let at = doc.tags.iter().position(|t| t.kind() == Some(TagCode::DefineFontAlignZones) && t.lead_id() == Some(id));
            match at {
                Some(i) => doc.put_tag(None, i, None),
                None => Ok(()),
            }
        }
        Kind::Text | Kind::EditText => {
            let tag = crate::import::text(doc, id, String::from_utf8_lossy(data).trim_end_matches('\n'))?;

            doc.swap_char(id, tag)
        }
        Kind::Binary => {
            let mut body = id.to_le_bytes().to_vec();
            body.extend([0; 4]);
            body.extend(data);

            doc.swap_char(id, RawTag::new(TagCode::DefineBinaryData as u16, &body))
        }
        _ => bail!("{}s can't be replaced from a file", kind.label()),
    }
}

pub struct Batch {
    pub done: usize,
    pub problems: Vec<String>,
}

pub fn import_folder(doc: &mut Document, scripts: &Scripts, root: &Path) -> Result<Batch> {
    let mut out = Batch { done: 0, problems: Vec::new() };
    let mut seen = HashSet::new();
    let mut live: Option<Scripts> = None;
    let stage = Stage::new(Arc::new(doc.clone()));
    let found: Vec<_> = walk(root)?.into_par_iter().map(|f| {
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = f.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let id = stem.split('_').nth(1).or(stem.split('_').next()).and_then(|n| n.parse::<u16>().ok());
        let id = id.filter(|id| stage.doc.chars.get(id).is_some_and(|c| stem.starts_with(c.kind.label()) && replaceable(c.kind).iter().any(|e| *e == ext || *e == "*")));
        let same = id.is_some_and(|id| std::fs::read(&f).is_ok_and(|d| batch::is_export(&stage, id, &ext, &d)));

        (f, ext, id, same)
    }).collect();
    // Shapes go first, while the pictures they were exported with are still there to match.
    let (shapes, rest): (Vec<_>, Vec<_>) = found.into_iter().filter(|f| !f.3).partition(|f| f.1 == "svg");
    for (f, ext, id, _) in shapes.into_iter().chain(rest) {
        if let Some(id) = id.filter(|id| seen.insert(*id)) {
            match replace(doc, id, &f) {
                Ok(()) => out.done += 1,
                Err(e) => out.problems.push(format!("{}: {e}", f.display())),
            }

            continue;
        }

        let inside = f.strip_prefix(root).unwrap_or(&f).with_extension("").to_string_lossy().replace('\\', "/");
        let inside = inside.strip_prefix("scripts/").unwrap_or(&inside).to_string();
        let script = scripts.list.iter().find(|s| ext == "as" && s.path == inside);
        if let Some(s) = script {
            let text = std::fs::read_to_string(&f)?;
            let now = live.as_ref().unwrap_or(scripts);
            if now.source(doc, s).ok().as_deref() == Some(text.as_str()) {
                continue;
            }

            match doc.put_source(now, s, &text) {
                Ok(()) => {
                    out.done += 1;
                    if matches!(s.spot, Spot::Class { .. }) {
                        live = Some(Scripts::of(doc));
                    }
                }
                Err(e) => out.problems.push(format!("{}: {e}", f.display())),
            }
        }
    }

    Ok(out)
}

fn walk(root: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut out = Vec::new();
    let mut queue = vec![root.to_path_buf()];
    while let Some(d) = queue.pop() {
        for e in std::fs::read_dir(&d)? {
            let e = e?;
            match e.file_type()?.is_dir() {
                true => queue.push(e.path()),
                false => out.push(e.path()),
            }
        }
    }

    out.sort();

    Ok(out)
}

