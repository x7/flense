use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use swf::avm2::types::{AbcFile, Index, Multiname, Namespace};
use swf::{SwfStr, SymbolClassLink, Tag, TagCode};

use crate::document::{Document, Kind, RawTag};
use crate::edit::{abc_bytes, encode, is_clean};
use crate::script::avm2::Abc;
use crate::script::class3::Unit;
use crate::script::index::{Scripts, Spot};
use crate::script::parse::{Source, parse};
use crate::script::pcode3::intern;
use crate::script::{compile2, patch3};

fn full(pack: &str, short: &str) -> String {
    match pack.is_empty() {
        true => short.to_string(),
        false => format!("{pack}.{short}"),
    }
}

fn halves(path: &str) -> (&str, &str) {
    path.rsplit_once('.').unwrap_or(("", path))
}

fn check_name(path: &str) -> Result<()> {
    match path.split('.').all(is_clean) {
        true => Ok(()),
        false => bail!("\"{path}\" can't be a class name"),
    }
}

struct Swap<'a> {
    from: (&'a str, &'a str),
    to: (&'a str, &'a str),
}

impl Swap<'_> {
    fn label(&self, s: &str) -> Option<String> {
        let join = |(p, n): (&str, &str)| match p.is_empty() {
            true => n.to_string(),
            false => format!("{p}:{n}"),
        };
        let rest = s.strip_prefix(&join(self.from))?;

        (rest.is_empty() || rest.starts_with('/')).then(|| join(self.to) + rest)
    }

    fn run(&self, abc: &Abc) -> AbcFile {
        let mut file = (*abc.file).clone();
        let bytes = |s: &str| s.as_bytes().to_vec();
        let taken = abc.file.instances.iter().flat_map(|i| &i.traits).chain(abc.file.classes.iter().flat_map(|c| &c.traits)).any(|t| abc.local_name(t.name) == self.from.1);
        let pool = &mut file.constant_pool;
        let short = Index::new(intern(&mut pool.strings, bytes(self.to.1)));
        let pack = Index::new(intern(&mut pool.strings, bytes(self.to.0)));
        let space = intern(&mut pool.namespaces, Namespace::Package(pack));
        let inner = intern(&mut pool.namespaces, Namespace::PackageInternal(pack));
        let home = |i: &Index<Namespace>| match abc.namespace(*i) {
            Some(Namespace::Package(s)) if abc.string(*s) == self.from.0 => Some(space),
            Some(Namespace::PackageInternal(s)) if abc.string(*s) == self.from.0 => Some(inner),
            _ => None,
        };
        for m in &mut pool.multinames {
            match m {
                Multiname::QName { namespace, name } if abc.string(*name) == self.from.1 => {
                    if let Some(s) = home(namespace) {
                        (*namespace, *name) = (Index::new(s), short);
                    }
                }
                Multiname::Multiname { namespace_set, name } if abc.string(*name) == self.from.1 && !taken => {
                    let set = &pool.namespace_sets[namespace_set.as_u30() as usize - 1];
                    let more: Vec<u32> = set.iter().filter_map(home).filter(|s| !set.iter().any(|n| n.as_u30() == *s)).collect();
                    if set.iter().any(|n| home(n).is_some()) {
                        let next = set.iter().copied().chain(more.into_iter().map(Index::new)).collect();
                        *namespace_set = Index::new(intern(&mut pool.namespace_sets, next));
                        *name = short;
                    }
                }
                _ => {}
            }
        }

        for i in 0..pool.namespaces.len() {
            let mut n = pool.namespaces[i].clone();
            if let Namespace::Protected(s) | Namespace::StaticProtected(s) | Namespace::Private(s) | Namespace::Namespace(s) = &mut n
                && let Some(l) = self.label(&abc.string(*s))
            {
                *s = Index::new(intern(&mut pool.strings, l.into_bytes()));
                pool.namespaces[i] = n;
            }
        }

        for s in pool.strings.iter_mut().filter(|_| !self.from.0.is_empty()) {
            let dotted = [full(self.from.0, self.from.1), format!("{}::{}", self.from.0, self.from.1)];
            let hit = dotted.iter().position(|d| s.as_slice() == d.as_bytes());
            match hit {
                Some(0) => *s = full(self.to.0, self.to.1).into_bytes(),
                Some(_) => *s = format!("{}::{}", self.to.0, self.to.1).into_bytes(),
                None => {}
            }
        }

        file
    }
}

fn template(name: &str, kind: Kind) -> String {
    let (pack, short) = halves(name);
    let (parent, args, pass) = match kind {
        Kind::Image => ("flash.display.BitmapData", "width:int = 0, height:int = 0", "width, height"),
        Kind::Sound => ("flash.media.Sound", "", ""),
        Kind::Font => ("flash.text.Font", "", ""),
        Kind::Binary => ("flash.utils.ByteArray", "", ""),
        Kind::Button => ("flash.display.SimpleButton", "", ""),
        _ => ("flash.display.MovieClip", "", ""),
    };

    format!("package {pack} {{\n    import {parent};\n\n    public class {short} extends {} {{\n        public function {short}({args}) {{\n            super({pass});\n        }}\n    }}\n}}\n", halves(parent).1)
}

pub fn path_of(src: &Source) -> Option<String> {
    src.classes.first().map(|c| full(&src.package, &c.path))
}

impl Document {
    pub fn rename_class(&mut self, scripts: &Scripts, from: &str, to: &str) -> Result<()> {
        let has = |p: &str| scripts.list.iter().any(|s| s.path == p.replace('.', "/") && matches!(s.spot, Spot::Class { .. }));
        if !has(from) {
            bail!("there is no class {from}");
        }

        if has(to) {
            bail!("there is already a class {to}");
        }

        check_name(to)?;
        let swap = Swap { from: halves(from), to: halves(to) };
        let mut tags: Vec<usize> = scripts.abcs.keys().copied().collect();
        tags.sort_unstable();
        for t in tags {
            let abc = scripts.abc(t).ok_or_else(|| anyhow!("that tag is gone"))?;
            self.put_abc(t, &swap.run(&abc))?;
        }

        for i in 0..self.tags.len() {
            let tag = self.tags[i].clone();
            if let Ok(Tag::SymbolClass(list)) = tag.parse(self.version()) {
                let next = list.iter().map(|l| SymbolClassLink {
                    id: l.id,
                    class_name: match l.class_name.as_bytes() == from.as_bytes() {
                        true => SwfStr::from_utf8_str(to),
                        false => l.class_name,
                    },
                }).collect();
                self.tags[i] = encode(&Tag::SymbolClass(next), self.version())?;
            }
        }

        self.refresh();

        Ok(())
    }

    pub fn move_class(&mut self, scripts: &Scripts, from: &str, to: &str, text: &str) -> Result<()> {
        self.rename_class(scripts, from, to)?;
        let scripts = Scripts::of(self);
        let path = to.replace('.', "/");
        let s = scripts.list.iter().find(|s| s.path == path).ok_or_else(|| anyhow!("the class {to} was lost"))?;

        self.put_source(&scripts, s, text)
    }

    pub fn link_class(&mut self, id: u16, name: &str) -> Result<()> {
        let scripts = Scripts::of(self);
        let has = |p: &str| scripts.list.iter().any(|s| s.path == p.replace('.', "/"));
        let old = self.names.get(&id).cloned();
        if let Some(o) = old.as_ref().filter(|o| has(o)) {
            return self.rename_class(&scripts, o, name);
        }

        let kind = self.chars.get(&id).ok_or_else(|| anyhow!("no character {id}"))?.kind;
        if !has(name) {
            self.add_class(&scripts, &template(name, kind))?;
        }

        let v = self.version();
        for i in 0..self.tags.len() {
            let tag = self.tags[i].clone();
            if let Ok(Tag::SymbolClass(mut list)) = tag.parse(v)
                && list.iter().any(|l| l.id == id)
            {
                list.iter_mut().filter(|l| l.id == id).for_each(|l| l.class_name = SwfStr::from_utf8_str(name));
                self.tags[i] = encode(&Tag::SymbolClass(list), v)?;
                self.refresh();

                return Ok(());
            }
        }

        let made = encode(&Tag::SymbolClass(vec![SymbolClassLink { id, class_name: SwfStr::from_utf8_str(name) }]), v)?;
        let from = self.chars[&id].tag;
        let at = self.tags[from..].iter().position(|t| t.kind() == Some(TagCode::ShowFrame)).map(|i| i + from).unwrap_or(self.tags.len());
        self.tags.insert(at, made);
        self.refresh();

        Ok(())
    }

    pub fn add_class(&mut self, scripts: &Scripts, text: &str) -> Result<String> {
        let src = parse(text)?;
        let path = path_of(&src).ok_or_else(|| anyhow!("there is no class in this text"))?;
        if src.classes.len() > 1 {
            bail!("add one class at a time");
        }

        check_name(&path)?;
        if scripts.list.iter().any(|s| s.path == path.replace('.', "/")) {
            bail!("there is already a class {path}");
        }

        match self.as3 {
            true => self.add_class3(scripts, &src, &path, text)?,
            false => self.add_class2(&path, text)?,
        }

        Ok(path.replace('.', "/"))
    }

    fn add_class3(&mut self, scripts: &Scripts, src: &Source, path: &str, text: &str) -> Result<()> {
        let abc = Abc::of(Arc::new(patch3::fresh(&src.package, &src.classes[0])?));
        let unit = Unit { path: path.to_string(), script: 0, item: 0 };
        let known: HashSet<String> = scripts.list.iter().filter(|s| matches!(s.spot, Spot::Class { .. })).map(|s| s.path.replace('/', ".")).chain([path.to_string()]).collect();
        let old = abc.source(&unit);
        let made = abc_bytes(&patch3::apply(&abc, &unit, &old, text, &known, false)?)?;
        let frame = self.tags.iter().position(|t| t.kind() == Some(TagCode::ShowFrame)).unwrap_or(self.tags.len());
        let last = self.tags[..frame].iter().rposition(|t| matches!(t.kind(), Some(TagCode::DoAbc | TagCode::DoAbc2))).map(|i| i + 1);
        let at = last.or_else(|| self.tags[..frame].iter().position(|t| t.kind() == Some(TagCode::SymbolClass))).unwrap_or(frame);
        let mut body = vec![1, 0, 0, 0];
        body.extend(path.replace('.', "/").as_bytes());
        body.push(0);
        body.extend(made);
        self.tags.insert(at, RawTag::new(TagCode::DoAbc2 as u16, &body));
        self.refresh();

        Ok(())
    }

    fn add_class2(&mut self, path: &str, text: &str) -> Result<()> {
        let data = compile2::compile(self.version(), text)?;
        let id = self.add_sprite()?;
        self.set_name(id, &format!("__Packages.{path}"))?;
        let at = self.tags.iter().rposition(|t| t.kind() == Some(TagCode::ExportAssets)).map(|i| i + 1).ok_or_else(|| anyhow!("the class could not be exported"))?;
        self.tags.insert(at, RawTag::new(TagCode::DoInitAction as u16, &[&id.to_le_bytes(), data.as_slice()].concat()));
        self.refresh();

        Ok(())
    }

    pub fn add_action(&mut self, owner: Option<u16>, frame: usize) -> Result<String> {
        let mut list = self.list_of(owner);
        let mut shows = list.iter().enumerate().filter(|(_, t)| t.kind() == Some(TagCode::ShowFrame)).map(|(i, _)| i);
        let at = shows.nth(frame).unwrap_or(list.len());
        list.insert(at, RawTag::new(TagCode::DoAction as u16, &[0]));

        self.set_list(owner, list);
        self.refresh();
        let scripts = Scripts::of(self);
        let made = scripts.list.iter().find(|s| matches!(s.spot, Spot::Action { owner: o, tag, sub: 0 } if o == owner && tag == at));

        made.map(|s| s.path.clone()).ok_or_else(|| anyhow!("the script wasn't added"))
    }
}
