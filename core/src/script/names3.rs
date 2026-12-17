use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use swf::avm2::types::{AbcFile, DefaultValue, Index, Method, Multiname, Namespace};

use super::ast::Expr;
use super::avm2::Abc;
use super::pcode3::{intern, names_in};

const BUILTINS: [&str; 40] = [
    "Object", "Array", "String", "int", "uint", "Number", "Boolean", "Function", "Class", "XML", "XMLList", "Date", "RegExp", "Error", "Namespace", "QName", "Math", "JSON", "void", "ArgumentError", "DefinitionError", "EvalError", "RangeError",
    "ReferenceError", "SecurityError", "SyntaxError", "TypeError", "URIError", "VerifyError", "UninitializedError", "trace", "parseInt", "parseFloat", "isNaN", "isFinite", "escape", "unescape", "encodeURI", "decodeURI", "encodeURIComponent",
];
const AS3: &str = "http://adobe.com/AS3/2006/builtin";

type Found = HashMap<String, Vec<u32>>;

pub struct Names<'a> {
    pub file: AbcFile,
    pub abc: &'a Abc,
    pub pack: String,
    pub short: String,
    pub imports: HashMap<String, String>,
    pub known: &'a HashSet<String>,
    near: Found,
    around: Found,
    pub own: Found,
    spaces: Vec<u32>,
}

fn add(to: &mut Found, name: String, i: u32) {
    let list = to.entry(name).or_default();
    if !list.contains(&i) {
        list.push(i);
    }
}

impl<'a> Names<'a> {
    pub fn new(abc: &'a Abc, pack: &str, imports: &[String], known: &'a HashSet<String>) -> Names<'a> {
        let imports = imports.iter().filter_map(|i| i.rsplit_once('.').map(|(_, n)| (n.to_string(), i.clone()))).collect();

        Names { file: (*abc.file).clone(), abc, pack: pack.into(), short: String::new(), imports, known, near: Found::new(), around: Found::new(), own: Found::new(), spaces: Vec::new() }
    }

    fn scan(&self, m: Index<Method>, to: &mut Found) {
        let body = match self.abc.body_of(m) {
            Some(b) => b,
            None => return,
        };
        for i in names_in(self.abc, &body.code) {
            if matches!(self.abc.multiname(Index::new(i)), Some(Multiname::QName { .. } | Multiname::Multiname { .. })) {
                add(to, self.abc.local_name(Index::new(i)), i);
            }
        }
    }

    pub fn near(&mut self, m: Option<Index<Method>>) {
        let mut found = Found::new();
        if let Some(m) = m {
            self.scan(m, &mut found);
        }

        self.near = found;
    }

    pub fn enter(&mut self, class: Option<usize>, short: &str, methods: &[Index<Method>]) {
        self.short = short.into();
        self.own.clear();
        let mut around = Found::new();
        methods.iter().for_each(|m| self.scan(*m, &mut around));
        self.around = around;
        let mut next = class;
        let mut seen = HashSet::new();
        while let Some(c) = next.filter(|c| seen.insert(*c)) {
            let inst = &self.abc.file.instances[c];
            for t in inst.traits.iter().chain(&self.abc.file.classes[c].traits) {
                add(&mut self.own, self.abc.local_name(t.name), t.name.as_u30());
            }

            next = self.abc.file.instances.iter().position(|i| self.abc.full_name(i.name) == self.abc.full_name(inst.super_name));
        }

        self.gather(class);
    }

    fn gather(&mut self, class: Option<usize>) {
        let used: Vec<u32> = self.around.values().chain(self.own.values()).flatten().copied().collect();
        let mut spaces = Vec::new();
        for i in used {
            let fits = |n: &u32| !matches!(self.abc.namespace(Index::new(*n)), Some(Namespace::Package(s)) if !self.abc.string(*s).is_empty());
            spaces.extend(self.spaces_of(i).into_iter().filter(fits));
        }

        let pack = self.pack.clone();
        let guard = class.and_then(|c| self.file.instances[c].protected_namespace).map(|n| n.as_u30());
        spaces.extend(guard);
        spaces.extend([self.space(Namespace::Package, ""), self.space(Namespace::PackageInternal, &pack), self.space(Namespace::Package, &pack), self.space(Namespace::Namespace, AS3)]);
        spaces.sort_unstable();
        spaces.dedup();
        self.spaces = spaces;
    }

    pub fn spaces_of(&self, i: u32) -> Vec<u32> {
        let at = (i as usize).wrapping_sub(1);
        match self.file.constant_pool.multinames.get(at) {
            Some(Multiname::QName { namespace, .. }) => vec![namespace.as_u30()],
            Some(Multiname::Multiname { namespace_set, .. }) => self.file.constant_pool.namespace_sets[namespace_set.as_u30() as usize - 1].iter().map(|n| n.as_u30()).collect(),
            _ => Vec::new(),
        }
    }

    pub fn text(&mut self, s: &str) -> Index<String> {
        Index::new(intern(&mut self.file.constant_pool.strings, s.as_bytes().to_vec()))
    }

    fn read(&self, i: Index<String>) -> &[u8] {
        match i.as_u30() {
            0 => b"",
            n => self.file.constant_pool.strings.get(n as usize - 1).map(Vec::as_slice).unwrap_or_default(),
        }
    }

    pub fn space(&mut self, kind: fn(Index<String>) -> Namespace, s: &str) -> u32 {
        let same = |n: &Namespace| match n {
            Namespace::Namespace(i) | Namespace::Package(i) | Namespace::PackageInternal(i) | Namespace::Protected(i) | Namespace::Explicit(i) | Namespace::StaticProtected(i) | Namespace::Private(i) => *n == kind(*i) && self.read(*i) == s.as_bytes(),
        };
        if let Some(i) = self.file.constant_pool.namespaces.iter().position(same) {
            return i as u32 + 1;
        }

        let text = self.text(s);
        self.file.constant_pool.namespaces.push(kind(text));

        self.file.constant_pool.namespaces.len() as u32
    }

    fn keep(&mut self, m: Multiname) -> u32 {
        intern(&mut self.file.constant_pool.multinames, m)
    }

    fn set(&mut self, mut list: Vec<u32>) -> Index<swf::avm2::types::NamespaceSet> {
        list.sort_unstable();
        list.dedup();
        let set = list.into_iter().map(Index::new).collect();

        Index::new(intern(&mut self.file.constant_pool.namespace_sets, set))
    }

    pub fn qname(&mut self, space: u32, name: &str) -> u32 {
        let name = self.text(name);

        self.keep(Multiname::QName { namespace: Index::new(space), name })
    }

    fn packed_at(&self, pack: &str, name: &str) -> Option<u32> {
        let fits = |m: &Multiname| match m {
            Multiname::QName { namespace, name: n } if self.read(*n) == name.as_bytes() => {
                matches!(self.file.constant_pool.namespaces.get((namespace.as_u30() as usize).wrapping_sub(1)), Some(Namespace::Package(s) | Namespace::PackageInternal(s)) if self.read(*s) == pack.as_bytes())
            }
            _ => false,
        };

        self.file.constant_pool.multinames.iter().position(fits).map(|i| i as u32 + 1)
    }

    pub fn packed(&mut self, pack: &str, name: &str) -> u32 {
        if let Some(i) = self.packed_at(pack, name) {
            return i;
        }

        let space = self.space(Namespace::Package, pack);

        self.qname(space, name)
    }

    fn wide(&mut self, spaces: Vec<u32>, name: &str) -> u32 {
        let name = match name {
            "*" => Index::new(0),
            n => self.text(n),
        };
        let namespace_set = self.set(spaces);

        self.keep(Multiname::Multiname { namespace_set, name })
    }

    pub fn late(&mut self) -> u32 {
        let namespace_set = self.set(self.spaces.clone());

        self.keep(Multiname::MultinameL { namespace_set })
    }

    fn known_names(&self, n: &str) -> Vec<u32> {
        self.near.get(n).or_else(|| self.around.get(n)).cloned().unwrap_or_default()
    }

    pub fn field(&mut self, n: &str, on_this: bool) -> u32 {
        if let Some(attr) = n.strip_prefix('@') {
            let name = match attr {
                "*" => Index::new(0),
                a => self.text(a),
            };
            let namespace_set = self.set(self.spaces.clone());

            return self.keep(Multiname::MultinameA { namespace_set, name });
        }

        let used = self.known_names(n);
        let own = self.own.get(n).cloned().unwrap_or_default();
        let mine: Vec<u32> = own.iter().flat_map(|i| self.spaces_of(*i)).collect();
        if let [only] = used.as_slice() {
            let spaces = self.spaces_of(*only);
            let open = |s: &u32| matches!(self.file.constant_pool.namespaces[*s as usize - 1], Namespace::Package(_) | Namespace::Namespace(_));
            let sure = on_this || spaces.len() > 1 || spaces.iter().all(open);
            if sure && mine.iter().all(|s| spaces.contains(s)) {
                return *only;
            }
        }

        if let ([only], true, true) = (own.as_slice(), used.is_empty(), on_this) {
            return *only;
        }

        let mut spaces: Vec<u32> = used.iter().flat_map(|i| self.spaces_of(*i)).chain(mine).collect();
        let needs_all = used.len() < 2;
        if needs_all {
            spaces.extend(self.spaces.clone());
        }

        self.wide(spaces, n)
    }

    pub fn lexical(&mut self, n: &str) -> (u32, bool) {
        let free = !self.own.contains_key(n);
        if free && let Some(i) = self.class(n) {
            return (i, true);
        }

        (self.field(n, true), false)
    }

    fn class(&mut self, n: &str) -> Option<u32> {
        if let Some(full) = self.imports.get(n).cloned() {
            let (pack, short) = full.rsplit_once('.').unwrap_or(("", &full));

            return Some(self.packed(pack, short));
        }

        if let Some(i) = self.helper(n) {
            return Some(i);
        }

        let near = match self.pack.is_empty() {
            true => n.to_string(),
            false => format!("{}.{n}", self.pack),
        };
        if self.known.contains(&near) || n == self.short {
            let pack = self.pack.clone();

            return Some(self.packed(&pack, n));
        }

        (BUILTINS.contains(&n) || self.known.contains(n)).then(|| self.packed("", n))
    }

    fn helper(&self, n: &str) -> Option<u32> {
        let traits = self.abc.file.scripts.iter().flat_map(|s| &s.traits);
        let hidden = |i: &Index<Multiname>| matches!(self.abc.multiname(*i), Some(Multiname::QName { namespace, .. }) if matches!(self.abc.namespace(*namespace), Some(Namespace::Private(_))));
        let near = |i: &&Index<Multiname>| self.known_names(n).contains(&i.as_u30());
        let list: Vec<Index<Multiname>> = traits.map(|t| t.name).filter(|i| self.abc.local_name(*i) == n && hidden(i)).collect();

        list.iter().find(near).or(match list.as_slice() {
            [only] => Some(only),
            _ => None,
        }).map(|i| i.as_u30())
    }

    pub fn kind(&mut self, t: &str) -> Result<u32> {
        if t == "*" {
            return Ok(0);
        }

        if let Some((base, inner)) = t.strip_suffix('>').and_then(|t| t.split_once(".<")) {
            let base_type = match base {
                "Vector" => self.packed("__AS3__.vec", "Vector"),
                other => self.kind(other)?,
            };
            let parameters = vec![Index::new(self.kind(inner)?)];

            return Ok(self.keep(Multiname::TypeName { base_type: Index::new(base_type), parameters }));
        }

        if let Some((pack, n)) = t.rsplit_once('.') {
            return Ok(self.packed(pack, n));
        }

        if let Some(i) = self.class(t) {
            return Ok(i);
        }

        let used = self.known_names(t).into_iter().find(|i| matches!(self.abc.multiname(Index::new(*i)), Some(Multiname::QName { .. })));
        match used.or_else(|| self.any_type(t)) {
            Some(i) => Ok(i),
            None => bail!("the type {t} is not known here, add an import for it"),
        }
    }

    fn any_type(&self, t: &str) -> Option<u32> {
        let fits = |i: &u32| {
            let m = Index::new(*i);

            matches!(self.abc.multiname(m), Some(Multiname::QName { .. })) && self.abc.local_name(m) == t && [self.pack.as_str(), ""].iter().any(|p| self.abc.full_name(m) == [p, t].iter().filter(|x| !x.is_empty()).copied().collect::<Vec<_>>().join("."))
        };

        (1..=self.abc.file.constant_pool.multinames.len() as u32).find(fits)
    }

    pub fn path(&mut self, parts: &[String]) -> Option<u32> {
        let (last, lead) = parts.split_last()?;
        let pack = lead.join(".");
        let full = format!("{pack}.{last}");
        let used = self.packed_at(&pack, last).is_some();
        let fits = !lead.is_empty() && (self.known.contains(&full) || self.imports.values().any(|i| *i == full) || used);

        fits.then(|| self.packed(&pack, last))
    }

    pub fn constant(&mut self, e: &Expr) -> Option<DefaultValue> {
        Some(match e {
            Expr::Int(n) => match (i32::try_from(*n), u32::try_from(*n)) {
                (Ok(i), _) => DefaultValue::Int(Index::new(intern(&mut self.file.constant_pool.ints, i))),
                (_, Ok(u)) => DefaultValue::Uint(Index::new(intern(&mut self.file.constant_pool.uints, u))),
                _ => DefaultValue::Double(Index::new(intern(&mut self.file.constant_pool.doubles, *n as f64))),
            },
            Expr::Str(s) => DefaultValue::String(self.text(s)),
            Expr::Lit(s) => match s.as_str() {
                "true" => DefaultValue::True,
                "false" => DefaultValue::False,
                "null" => DefaultValue::Null,
                "undefined" => DefaultValue::Undefined,
                "NaN" => {
                    let at = self.file.constant_pool.doubles.iter().position(|d| d.is_nan()).unwrap_or_else(|| {
                        self.file.constant_pool.doubles.push(f64::NAN);

                        self.file.constant_pool.doubles.len() - 1
                    });

                    DefaultValue::Double(Index::new(at as u32 + 1))
                }
                n => DefaultValue::Double(Index::new(intern(&mut self.file.constant_pool.doubles, n.parse().ok()?))),
            },
            _ => return None,
        })
    }
}
