use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use swf::avm2::types::{AbcFile, Class, ConstantPool, Index, Instance, Method, MethodBody, MethodFlags, Multiname, Namespace, Script, Trait, TraitKind};

use super::ast::{Expr, Function, Stmt};
use super::avm2::Abc;
use super::class3::Unit;
use super::compile3::{Job, Spec, build, new_method, signature};
use super::names3::Names;
use super::pcode3;
use super::parse::{ClassSrc, Head, MemberSrc, Role, Source, parse};

type Key = (String, bool, Role);

fn key(m: &MemberSrc) -> Key {
    match m {
        MemberSrc::Field { name, stat, .. } => (name.clone(), *stat, Role::Plain),
        MemberSrc::Method { func, stat, role, .. } => (func.name.clone(), *stat, *role),
    }
}

fn fits(t: &Trait, role: Role, field: bool) -> bool {
    match (&t.kind, role) {
        (TraitKind::Getter { .. }, r) => r == Role::Getter,
        (TraitKind::Setter { .. }, r) => r == Role::Setter,
        (TraitKind::Slot { .. } | TraitKind::Const { .. }, _) => field,
        (TraitKind::Class { .. }, _) => false,
        (_, r) => r == Role::Plain && !field,
    }
}

fn method_of(t: &Trait) -> Option<Index<Method>> {
    match &t.kind {
        TraitKind::Method { method, .. } | TraitKind::Getter { method, .. } | TraitKind::Setter { method, .. } => Some(*method),
        TraitKind::Function { function, .. } => Some(*function),
        _ => None,
    }
}

struct Patch<'a, 'b> {
    names: Names<'a>,
    abc: &'b Abc,
    force: bool,
}

impl Patch<'_, '_> {
    fn traits(&mut self, class: usize, stat: bool) -> &mut Vec<Trait> {
        match stat {
            true => &mut self.names.file.classes[class].traits,
            false => &mut self.names.file.instances[class].traits,
        }
    }

    fn find(&mut self, class: usize, m: &MemberSrc) -> Option<usize> {
        let (n, stat, role) = key(m);
        let field = matches!(m, MemberSrc::Field { .. });
        let abc = self.abc;

        self.traits(class, stat).iter().position(|t| fits(t, role, field) && abc.local_name(t.name) == n)
    }

    fn scope_of(&self, m: Option<Index<Method>>) -> u32 {
        m.and_then(|m| self.abc.body_of(m)).map(|b| b.init_scope_depth).unwrap_or(1)
    }

    fn compile(&mut self, f: &Function, m: Index<Method>, spec: Spec) -> Result<()> {
        self.names.near(Some(m));
        let odd = self.abc.body_of(m).is_some_and(|b| super::avm2::steps(b).values().any(|s| matches!(s.op, swf::avm2::types::Op::GetOuterScope { .. } | swf::avm2::types::Op::DxnsLate)));
        if odd {
            bail!("{} uses an XML namespace statement, edit its P-code instead", f.name);
        }

        build(&mut self.names, f, m, spec).map_err(|e| match f.name.is_empty() {
            true => e,
            false => anyhow!("{}: {e}", f.name),
        })
    }

    fn space_for(&mut self, class: usize, access: &str, stat: bool) -> Result<u32> {
        let pack = self.names.pack.clone();
        let inst = self.abc.file.instances[class].clone();
        Ok(match access {
            "public" | "" => self.names.space(Namespace::Package, ""),
            "internal" => self.names.space(Namespace::PackageInternal, &pack),
            "protected" => {
                let full = self.abc.full_name(inst.name);
                let label = match full.rsplit_once('.') {
                    Some((p, n)) => format!("{p}:{n}"),
                    None => full,
                };
                let held = inst.protected_namespace.and_then(|n| self.abc.namespace(n)).map(|n| match n {
                    Namespace::Protected(s) => self.abc.string(*s),
                    _ => label.clone(),
                });
                let made = self.names.space(Namespace::Protected, held.as_deref().unwrap_or(&label));
                self.names.file.instances[class].protected_namespace.get_or_insert(Index::new(made));

                match stat {
                    true => self.names.space(Namespace::StaticProtected, &label),
                    false => made,
                }
            }
            "private" => {
                let own = inst.traits.iter().chain(&self.abc.file.classes[class].traits).find_map(|t| match self.abc.multiname(t.name) {
                    Some(Multiname::QName { namespace, .. }) if matches!(self.abc.namespace(*namespace), Some(Namespace::Private(_))) => Some(namespace.as_u30()),
                    _ => None,
                });

                own.unwrap_or_else(|| {
                    let label = self.names.text("");
                    self.names.file.constant_pool.namespaces.push(Namespace::Private(label));

                    self.names.file.constant_pool.namespaces.len() as u32
                })
            }
            other => bail!("members can't be added to the namespace {other}"),
        })
    }

    fn add(&mut self, class: usize, m: &MemberSrc) -> Result<()> {
        let (n, stat, role) = key(m);
        let head = match m {
            MemberSrc::Field { head, .. } | MemberSrc::Method { head, .. } => head.clone(),
        };
        let space = self.space_for(class, &head.access, stat)?;
        let name = Index::new(self.names.qname(space, &n));
        let kind = match m {
            MemberSrc::Field { kind, .. } => {
                let type_name = Index::new(self.names.kind(kind.as_deref().unwrap_or("*"))?);

                match head.constant {
                    true => TraitKind::Const { slot_id: 0, type_name, value: None },
                    false => TraitKind::Slot { slot_id: 0, type_name, value: None },
                }
            }
            MemberSrc::Method { .. } => {
                let method = new_method(&mut self.names);

                match role {
                    Role::Plain => TraitKind::Method { disp_id: 0, method },
                    Role::Getter => TraitKind::Getter { disp_id: 0, method },
                    Role::Setter => TraitKind::Setter { disp_id: 0, method },
                }
            }
        };
        self.traits(class, stat).push(Trait { name, kind, metadata: Vec::new(), is_final: head.is_final, is_override: head.is_override });
        self.names.own.entry(n).or_default().push(name.as_u30());

        Ok(())
    }

    fn field(&mut self, class: usize, old: Option<&MemberSrc>, new: &MemberSrc) -> Result<bool> {
        let at = match self.find_any(class, new) {
            Some(a) => a,
            None => bail!("{} was not found", key(new).0),
        };
        let (n, stat, _) = key(new);
        let (kind, value) = match new {
            MemberSrc::Field { kind, value, .. } => (kind, value),
            _ => return Ok(false),
        };
        let type_name = Index::new(self.names.kind(kind.as_deref().unwrap_or("*"))?);
        let before = match old {
            Some(MemberSrc::Field { value, .. }) => value.clone(),
            _ => None,
        };
        let held = match &self.traits(class, stat)[at].kind {
            TraitKind::Slot { value, .. } | TraitKind::Const { value, .. } => value.is_some(),
            _ => false,
        };
        let plain = value.as_ref().and_then(|v| self.names.constant(v));
        let same = before == *value && old.is_some();
        let next = match (same, held || before.is_none()) {
            (true, _) => None,
            (_, true) => plain,
            _ => None,
        };
        let moved = !same && (before.is_some() && !held || value.is_some() && next.is_none());
        match &mut self.traits(class, stat)[at].kind {
            TraitKind::Slot { type_name: t, value, .. } | TraitKind::Const { type_name: t, value, .. } => {
                *t = type_name;
                if !same {
                    *value = next;
                }
            }
            _ => bail!("{n} is not a variable"),
        }

        Ok(moved)
    }

    fn find_any(&mut self, class: usize, m: &MemberSrc) -> Option<usize> {
        let (n, stat, role) = key(m);
        let field = matches!(m, MemberSrc::Field { .. });
        let wanted = self.names.own.get(&n).cloned().unwrap_or_default();

        self.traits(class, stat).iter().position(|t| fits(t, role, field) && wanted.contains(&t.name.as_u30()))
    }

    fn inits(&mut self, class: usize, src: &ClassSrc, stat: bool) -> Vec<(String, Expr)> {
        let mut out = Vec::new();
        for m in &src.members {
            let (n, v) = match m {
                MemberSrc::Field { name, stat: s, value: Some(v), .. } if *s == stat => (name, v),
                _ => continue,
            };
            let at = self.find_any(class, m);
            let late = at.is_some_and(|a| matches!(&self.traits(class, stat)[a].kind, TraitKind::Slot { value: None, .. } | TraitKind::Const { value: None, .. }));
            if late {
                out.push((n.clone(), v.clone()));
            }
        }

        out
    }

    fn class(&mut self, class: usize, old: &ClassSrc, new: &ClassSrc) -> Result<()> {
        if old == new && !self.force {
            return Ok(());
        }

        if old.is_interface != new.is_interface {
            bail!("a class can't be turned into an interface or back");
        }

        if new.is_interface {
            return self.contract(class, old, new);
        }

        let (inst, cls) = (self.abc.file.instances[class].clone(), self.abc.file.classes[class].clone());
        let methods: Vec<Index<Method>> = inst.traits.iter().chain(&cls.traits).filter_map(method_of).chain([inst.init_method, cls.init_method]).collect();
        let short = new.path.clone();
        self.names.enter(Some(class), &short, &methods);
        let ctor = |m: &&MemberSrc| matches!(m, MemberSrc::Method { func, stat: false, role: Role::Plain, .. } if func.name == short);
        let before: Vec<&MemberSrc> = old.members.iter().filter(|m| !ctor(m)).collect();
        let after: Vec<&MemberSrc> = new.members.iter().filter(|m| !ctor(m)).collect();
        for m in before.iter().filter(|b| !after.iter().any(|a| key(a) == key(b))) {
            if let Some(i) = self.find(class, m) {
                self.traits(class, key(m).1).remove(i);
            }
        }

        let match_of = |m: &MemberSrc| before.iter().find(|b| key(b) == key(m)).copied();
        for m in after.iter().filter(|m| match_of(m).is_none()) {
            self.add(class, m)?;
        }

        let opened = after.iter().any(|m| match_of(m).is_some_and(|w| access(w) != access(m)));
        self.force |= opened;
        let (mut redo_static, mut redo_own) = (old.setup != new.setup || self.force, self.force);
        for m in &after {
            let was = match_of(m);
            let head = |m: &MemberSrc| match m {
                MemberSrc::Field { head, .. } | MemberSrc::Method { head, .. } => head.clone(),
            };
            if was.is_some_and(|w| head(w) != head(m)) {
                self.rehead(class, m, &head(m))?;
            }

            if was == Some(*m) && !self.force {
                continue;
            }

            match m {
                MemberSrc::Field { stat, .. } => {
                    let moved = self.field(class, was, m)?;
                    redo_static |= moved && *stat;
                    redo_own |= moved && !stat;
                }
                MemberSrc::Method { func, stat, .. } => self.method(class, m, func, *stat, &inst.init_method, &cls.init_method)?,
            }
        }

        let gone = |stat: bool| before.iter().any(|b| matches!(b, MemberSrc::Field { stat: s, value: Some(_), .. } if *s == stat) && !after.iter().any(|a| key(a) == key(b)));
        if redo_static || gone(true) {
            let inits = self.inits(class, new, true);
            let f = Function { body: new.setup.clone(), ..Default::default() };
            self.compile(&f, cls.init_method, Spec { job: Job::Setup, inits, scope: self.scope_of(Some(cls.init_method)), ctor: false, ..Default::default() })?;
        }

        let (was, now) = (old.members.iter().find(ctor), new.members.iter().find(ctor));
        if redo_own || was != now || gone(false) {
            let mut f = match now {
                Some(MemberSrc::Method { func, .. }) => func.clone(),
                _ => Function { name: short.clone(), ..Default::default() },
            };
            let calls = f.body.iter().any(|s| matches!(s, Stmt::Expr(Expr::Call(c, _)) if **c == super::ast::name("super")));
            let mut seen = calls;
            super::ast::walk_exprs(&mut f.body, &mut |e| seen |= matches!(e, Expr::Call(c, _) if **c == super::ast::name("super")));
            if !seen {
                f.body.insert(0, Stmt::Expr(super::ast::call(super::ast::name("super"), Vec::new())));
            }

            let inits = self.inits(class, new, false);
            self.compile(&f, inst.init_method, Spec { job: Job::Setup, inits, scope: self.scope_of(Some(inst.init_method)), ctor: true, ..Default::default() })?;
        }

        Ok(())
    }

    fn rehead(&mut self, class: usize, m: &MemberSrc, head: &Head) -> Result<()> {
        let (n, stat, _) = key(m);
        let at = self.find_any(class, m).ok_or_else(|| anyhow!("{n} was not found"))?;
        let space = self.space_for(class, &head.access, stat)?;
        let held = self.traits(class, stat)[at].name.as_u30();
        let moved = !self.names.spaces_of(held).contains(&space);
        let name = self.names.qname(space, &n);
        let t = &mut self.traits(class, stat)[at];
        t.is_final = head.is_final;
        t.is_override = head.is_override;
        t.kind = match (t.kind.clone(), head.constant) {
            (TraitKind::Slot { slot_id, type_name, value }, true) => TraitKind::Const { slot_id, type_name, value },
            (TraitKind::Const { slot_id, type_name, value }, false) => TraitKind::Slot { slot_id, type_name, value },
            (k, _) => k,
        };
        if moved {
            t.name = Index::new(name);
            self.names.own.insert(n, vec![name]);
        }

        Ok(())
    }

    fn contract(&mut self, class: usize, old: &ClassSrc, new: &ClassSrc) -> Result<()> {
        let pack = self.names.pack.clone();
        let label = labelled(&pack, &new.path);
        self.names.enter(Some(class), &new.path, &[]);
        let space = self.names.space(Namespace::Namespace, &label);
        let mut traits = Vec::new();
        for m in &new.members {
            let (func, role) = match m {
                MemberSrc::Method { func, role, .. } => (func, *role),
                MemberSrc::Field { name, .. } => bail!("{name}: an interface can only have functions"),
            };
            if old.members.contains(m)
                && let Some(at) = self.find(class, m)
            {
                traits.push(self.traits(class, false)[at].clone());
                continue;
            }

            let method = Index::new(self.names.file.methods.len() as u32);
            self.names.file.methods.push(Method { name: Index::new(0), params: Vec::new(), return_type: Index::new(0), flags: MethodFlags::HAS_PARAM_NAMES, body: None });
            signature(&mut self.names, func, method, false)?;
            let name = Index::new(self.names.qname(space, &func.name));
            let kind = match role {
                Role::Plain => TraitKind::Method { disp_id: 0, method },
                Role::Getter => TraitKind::Getter { disp_id: 0, method },
                Role::Setter => TraitKind::Setter { disp_id: 0, method },
            };
            traits.push(Trait { name, kind, metadata: Vec::new(), is_final: false, is_override: false });
        }

        *self.traits(class, false) = traits;

        Ok(())
    }

    fn reparent(&mut self, script: usize, class: usize, new: &ClassSrc) -> Result<()> {
        self.names.enter(Some(class), &new.path, &[]);
        let list = new.interfaces.iter().map(|i| self.names.kind(i).map(Index::new)).collect::<Result<Vec<_>>>()?;
        self.names.file.instances[class].interfaces = list;
        if new.is_interface {
            return Ok(());
        }

        let parent = self.names.kind(new.parent.as_deref().unwrap_or("Object"))?;
        if self.names.file.instances[class].super_name.as_u30() == parent {
            return Ok(());
        }

        self.names.file.instances[class].super_name = Index::new(parent);
        if self.names.file.instances[class].protected_namespace.is_none() {
            let label = labelled(&self.names.pack.clone(), &new.path);
            let space = self.names.space(Namespace::Protected, &label);
            self.names.file.instances[class].protected_namespace = Some(Index::new(space));
        }

        let setup = self.names.file.scripts[script].init_method;
        let text = pcode3::disassemble(&Abc::of(Arc::new(self.names.file.clone())), setup);
        let lines: Vec<&str> = text.lines().collect();
        let word = |i: usize| lines[i].split_whitespace().next().unwrap_or("");
        let at = lines.iter().position(|l| l.trim() == format!("newclass {class}")).ok_or_else(|| anyhow!("this class is set up in an unusual way"))?;
        let from = (0..at).rev().find(|i| matches!(word(*i), "getscopeobject" | "findpropstrict" | "findproperty" | "getglobalscope")).ok_or_else(|| anyhow!("this class is set up in an unusual way"))?;
        let to = (at..lines.len()).find(|i| matches!(word(*i), "initproperty" | "setproperty" | "setslot")).ok_or_else(|| anyhow!("this class is set up in an unusual way"))?;
        let made = scope_chain(&mut self.names, parent, class);
        let deep = made.matches("pushscope").count() as u32;
        let mut out: Vec<String> = lines[..=from].iter().map(|l| l.to_string()).collect();
        out.push(made);
        out.extend(lines[to..].iter().map(|l| l.to_string()));
        for l in &mut out {
            *l = match l.split_once(' ') {
                Some((".maxstack", n)) => format!(".maxstack {}", n.parse::<u32>()?.max(3)),
                Some((".maxscope", n)) => format!(".maxscope {}", n.parse::<u32>()?.max(deep + 2)),
                _ => continue,
            };
        }

        pcode3::assemble(&mut self.names.file, setup, &out.join("\n"))
    }

    fn method(&mut self, class: usize, m: &MemberSrc, func: &Function, stat: bool, own: &Index<Method>, cls: &Index<Method>) -> Result<()> {
        let at = self.find_any(class, m).ok_or_else(|| anyhow!("{} was not found", func.name))?;
        let target = match method_of(&self.traits(class, stat)[at]) {
            Some(t) => t,
            None => return Ok(()),
        };
        if self.names.file.methods[target.as_u30() as usize].body.is_none() {
            match self.force {
                true => return Ok(()),
                false => bail!("{} is native and has no code", func.name),
            }
        }

        let known = self.abc.body_of(target).map(|b| b.init_scope_depth);
        let base = match stat {
            true => cls,
            false => own,
        };
        let scope = known.unwrap_or_else(|| self.scope_of(Some(*base)));

        self.compile(func, target, Spec { scope, ..Default::default() })
    }
}

fn access(m: &MemberSrc) -> String {
    let (MemberSrc::Field { head, .. } | MemberSrc::Method { head, .. }) = m;

    head.access.clone()
}

fn labelled(pack: &str, short: &str) -> String {
    match pack.is_empty() {
        true => short.to_string(),
        false => format!("{pack}:{short}"),
    }
}

fn scope_chain(names: &mut Names, parent: u32, class: usize) -> String {
    let mut chain = vec![parent];
    while let Some(i) = chain.last().and_then(|p| names.file.instances.iter().find(|i| i.name.as_u30() == *p)) {
        let up = i.super_name.as_u30();
        if chain.contains(&up) || up == 0 {
            break;
        }

        chain.push(up);
    }

    let base = names.packed("", "Object");
    if !chain.contains(&base) {
        chain.push(base);
    }

    chain.reverse();
    let mut out = String::new();
    for c in &chain[..chain.len() - 1] {
        out.push_str(&format!("getlex #{c}\npushscope\n"));
    }

    out.push_str(&format!("getlex #{parent}\ndup\npushscope\nnewclass {class}\n{}", "popscope\n".repeat(chain.len())));

    out
}

pub fn fresh(pack: &str, src: &ClassSrc) -> Result<AbcFile> {
    let text = |s: &str| s.as_bytes().to_vec();
    let named = |space: u32, name: u32| Multiname::QName { namespace: Index::new(space), name: Index::new(name) };
    let empty = |i: u32| Method { name: Index::new(0), params: Vec::new(), return_type: Index::new(0), flags: MethodFlags::empty(), body: Some(Index::new(i)) };
    let body = |i: u32, code: Vec<u8>| MethodBody { method: Index::new(i), max_stack: 3, num_locals: 1, init_scope_depth: 0, max_scope_depth: 4, code, exceptions: Vec::new(), traits: Vec::new() };
    let holder = Trait { name: Index::new(1), kind: TraitKind::Class { slot_id: 1, class: Index::new(0) }, metadata: Vec::new(), is_final: false, is_override: false };
    let label = labelled(pack, &src.path);
    let parent = Index::new(match src.is_interface {
        true => 0,
        false => 2,
    });
    let file = AbcFile {
        major_version: 46,
        minor_version: 16,
        constant_pool: ConstantPool {
            ints: Vec::new(),
            uints: Vec::new(),
            doubles: Vec::new(),
            strings: vec![text(pack), text(&src.path), text(""), text("Object"), text(&label)],
            namespaces: vec![Namespace::Package(Index::new(1)), Namespace::Package(Index::new(3)), Namespace::Protected(Index::new(5))],
            namespace_sets: Vec::new(),
            multinames: vec![named(1, 2), named(2, 4)],
        },
        methods: (0..3).map(empty).collect(),
        metadata: Vec::new(),
        instances: vec![Instance { name: Index::new(1), super_name: parent, is_sealed: true, is_final: false, is_interface: src.is_interface, protected_namespace: (!src.is_interface).then_some(Index::new(3)), interfaces: Vec::new(), init_method: Index::new(0), traits: Vec::new() }],
        classes: vec![Class { init_method: Index::new(1), traits: Vec::new() }],
        scripts: vec![Script { init_method: Index::new(2), traits: vec![holder] }],
        method_bodies: vec![body(0, vec![0xd0, 0x30, 0xd0, 0x49, 0, 0x47]), body(1, vec![0xd0, 0x30, 0x47]), body(2, Vec::new())],
    };
    let abc = Abc::of(Arc::new(file));
    let known = HashSet::new();
    let mut names = Names::new(&abc, pack, &[], &known);
    let chain = match src.is_interface {
        true => "pushnull\nnewclass 0\n".to_string(),
        false => scope_chain(&mut names, 2, 0),
    };
    pcode3::assemble(&mut names.file, Index::new(2), &format!(".maxstack 3\n.locals 1\n.initscope 0\n.maxscope 4\ngetlocal0\npushscope\ngetscopeobject 0\n{chain}initproperty #1\nreturnvoid\n"))?;
    let mut file = names.file;
    if src.is_interface {
        file.methods[0].body = None;
        file.method_bodies.remove(0);
        file.methods[1].body = Some(Index::new(0));
        file.methods[2].body = Some(Index::new(1));
    }

    Ok(file)
}

pub fn apply(abc: &Abc, unit: &Unit, old: &str, new: &str, known: &HashSet<String>, force: bool) -> Result<AbcFile> {
    let (old, new) = (parse(old)?, parse(new)?);
    let (pack, _) = unit.split();
    if old.package != new.package {
        bail!("moving a class to another package isn't supported");
    }

    let mut p = Patch { names: Names::new(abc, pack, &new.imports, known), abc, force };
    let traits = &abc.file.scripts[unit.script].traits;
    let find = |path: &str| traits.iter().find_map(|t| match &t.kind {
        TraitKind::Class { class, .. } if abc.local_name(t.name) == path => Some(class.as_u30() as usize),
        _ => None,
    });
    let mut moved = false;
    for (a, b) in old.classes.iter().zip(&new.classes).filter(|(a, b)| a.path == b.path && (&a.parent, &a.interfaces) != (&b.parent, &b.interfaces)) {
        let class = find(&b.path).ok_or_else(|| anyhow!("the class {} was not found", a.path))?;
        p.reparent(unit.script, class, b)?;
        moved = true;
    }

    if moved {
        let next = Abc::of(Arc::new(p.names.file));

        return patch(&next, unit, &parse(&next.source(unit))?, new, known, force);
    }

    patch(abc, unit, &old, new, known, force)
}

fn patch(abc: &Abc, unit: &Unit, old: &Source, new: Source, known: &HashSet<String>, force: bool) -> Result<AbcFile> {
    let (pack, _) = unit.split();
    let mut p = Patch { names: Names::new(abc, pack, &new.imports, known), abc, force };
    let traits = &abc.file.scripts[unit.script].traits;
    if old.body != new.body || force {
        loose(&mut p, traits, &old.body, &new.body)?;
    }

    let paths = |s: &super::parse::Source| s.classes.iter().map(|c| c.path.clone()).collect::<Vec<_>>();
    if paths(old) != paths(&new) {
        bail!("adding, removing or renaming classes isn't supported");
    }

    for (a, b) in old.classes.iter().zip(&new.classes) {
        let idx = traits.iter().find_map(|t| match &t.kind {
            TraitKind::Class { class, .. } if abc.local_name(t.name) == b.path => Some(class.as_u30() as usize),
            _ => None,
        });
        p.class(idx.ok_or_else(|| anyhow!("the class {} was not found", b.path))?, a, b)?;
    }

    Ok(p.names.file)
}

fn loose(p: &mut Patch, traits: &[Trait], old: &[Stmt], new: &[Stmt]) -> Result<()> {
    for s in new {
        if old.contains(s) && !p.force {
            continue;
        }

        let f = match s {
            Stmt::Func(f) => f,
            _ if p.force => continue,
            _ => bail!("only functions and classes can be edited here"),
        };
        let m = traits.iter().find(|t| p.abc.local_name(t.name) == f.name).and_then(method_of).ok_or_else(|| anyhow!("adding functions isn't supported here"))?;
        p.names.enter(None, "", &[m]);
        let scope = p.scope_of(Some(m));
        p.compile(f, m, Spec { scope, ..Default::default() })?;
    }

    match new.len() < old.len() {
        true => bail!("removing functions isn't supported"),
        false => Ok(()),
    }
}
