use swf::avm2::types::{Index, Multiname, Namespace, Trait, TraitKind};

use super::ast::{Expr, Function, Stmt, name};
use super::avm2::Abc;
use super::class::{ClassDef, Member};
use super::print::Printer;

#[derive(Clone, Debug)]
pub struct Unit {
    pub path: String,
    pub script: usize,
    pub item: usize,
}

impl Unit {
    pub fn split(&self) -> (&str, &str) {
        self.path.rsplit_once('.').unwrap_or(("", &self.path))
    }
}

impl Abc {
    pub fn units(&self) -> Vec<Unit> {
        let mut out = Vec::new();
        for (script, s) in self.file.scripts.iter().enumerate() {
            let shown = |t: &&(usize, &Trait)| !matches!(self.access(t.1.name), "private ") || s.traits.len() == 1;
            let all: Vec<(usize, &Trait)> = s.traits.iter().enumerate().collect();
            let picked: Vec<&(usize, &Trait)> = all.iter().filter(shown).collect();
            out.extend(picked.into_iter().map(|(item, t)| Unit { path: self.full_name(t.name), script, item: *item }));
        }

        out
    }

    fn custom_namespace(&self, uri: &str) -> String {
        let known = match uri {
            "http://adobe.com/AS3/2006/builtin" => "AS3",
            "http://www.adobe.com/2006/actionscript/flash/proxy" => "flash_proxy",
            "http://www.adobe.com/2006/flex/mx/internal" => "mx_internal",
            "" => "public",
            _ => "",
        };
        if !known.is_empty() {
            return known.into();
        }

        let traits = self.file.scripts.iter().flat_map(|s| &s.traits).chain(self.file.classes.iter().flat_map(|c| &c.traits));
        let named = traits.filter(|t| matches!(&t.kind, TraitKind::Const { value: Some(v), .. } if self.default_value(v) == Expr::Str(uri.to_string()))).map(|t| self.local_name(t.name)).next();

        named.unwrap_or_else(|| "public".into())
    }

    fn access_word(&self, i: Index<Multiname>) -> String {
        if let Some(Multiname::QName { namespace, .. }) = self.multiname(i)
            && let Some(Namespace::Namespace(uri)) = self.namespace(*namespace)
        {
            return format!("{} ", self.custom_namespace(&self.string(*uri)));
        }

        self.access(i).to_string()
    }

    fn access(&self, i: Index<Multiname>) -> &'static str {
        let ns = match self.multiname(i) {
            Some(Multiname::QName { namespace, .. }) => self.namespace(*namespace),
            _ => None,
        };
        match ns {
            Some(Namespace::Private(_)) => "private ",
            Some(Namespace::Protected(_) | Namespace::StaticProtected(_)) => "protected ",
            Some(Namespace::PackageInternal(_)) => "internal ",
            _ => "public ",
        }
    }

    pub fn source(&self, unit: &Unit) -> String {
        self.imports.borrow_mut().clear();
        let script = &self.file.scripts[unit.script];
        let item = &script.traits[unit.item];
        let mut inner = Printer::new();
        self.print_item(item, &mut inner);
        let (pack, short) = unit.split();
        let mut p = Printer::new();
        let head = match pack.is_empty() {
            true => "package {".to_string(),
            false => format!("package {pack} {{"),
        };
        p.line(&head);
        p.indent(|p| {
            let imports: Vec<String> = self.imports.borrow().iter().filter(|i| i.rsplit_once('.').is_some_and(|(q, n)| q != pack && n != short)).cloned().collect();
            for i in &imports {
                p.line(&format!("import {i};"));
            }

            if !imports.is_empty() {
                p.line("");
            }

            for l in inner.out.lines() {
                p.line(l);
            }
        });
        p.line("}");

        let helpers: Vec<&Trait> = script.traits.iter().enumerate().filter(|(i, t)| *i != unit.item && self.access(t.name) == "private ").map(|(_, t)| t).collect();
        for h in helpers {
            p.line("");
            self.print_item(h, &mut p);
        }

        p.out
    }

    fn print_item(&self, t: &Trait, p: &mut Printer) {
        match &t.kind {
            TraitKind::Class { class, .. } => self.class_def(class.as_u30() as usize, t).print(p),
            _ => {
                let members = vec![self.member(t, "", "this")].into_iter().flatten().collect();
                let def = ClassDef { header: String::new(), members };
                def.print_members(p);
            }
        }
    }

    fn class_def(&self, idx: usize, t: &Trait) -> ClassDef {
        let inst = &self.file.instances[idx];
        let class = &self.file.classes[idx];
        let short = self.local_name(inst.name);
        let mut header = String::new();
        self.metadata(t, &mut header);
        header.push_str(match self.access(inst.name) {
            "private " => "",
            other => other,
        });
        if inst.is_final && !inst.is_interface {
            header.push_str("final ");
        }

        if !inst.is_sealed && !inst.is_interface {
            header.push_str("dynamic ");
        }

        header.push_str(match inst.is_interface {
            true => "interface ",
            false => "class ",
        });
        header.push_str(&short);
        let parent = self.type_name(inst.super_name);
        if !inst.is_interface && parent != "Object" && parent != "*" {
            header.push_str(&format!(" extends {parent}"));
        }

        if !inst.interfaces.is_empty() {
            let list: Vec<String> = inst.interfaces.iter().map(|i| self.interface_name(*i)).collect();
            header.push_str(match inst.is_interface {
                true => " extends ",
                false => " implements ",
            });
            header.push_str(&list.join(", "));
        }

        let mut statics: Vec<Member> = class.traits.iter().filter_map(|t| self.member(t, "static ", &short)).collect();
        let mut fields: Vec<Member> = inst.traits.iter().filter_map(|t| self.member(t, "", "this")).collect();
        let mut setup = self.function_in(class.init_method, "", &short).body;
        lift_values(&mut setup, &mut statics, &short);
        let mut members = Vec::new();
        if inst.is_interface {
            mark_bodiless(&mut fields);
            return ClassDef { header, members: fields };
        }

        let mut ctor = self.function(inst.init_method, &short);
        ctor.ret = None;
        lift_fields(&mut ctor, &mut fields);
        let (static_fields, static_methods) = split(statics);
        let (own_fields, methods) = split(fields);
        members.extend(static_fields);
        if !setup.is_empty() {
            members.push(Member::Setup(setup));
        }

        members.extend(own_fields);
        members.push(Member::Method { prefix: "public ".into(), func: ctor, bodiless: false });
        members.extend(static_methods);
        members.extend(methods);

        ClassDef { header, members }
    }

    fn interface_name(&self, i: Index<Multiname>) -> String {
        if let Some(Multiname::Multiname { name, .. }) = self.multiname(i) {
            return self.string(*name);
        }

        self.type_name(i)
    }

    fn metadata(&self, t: &Trait, out: &mut String) {
        for i in &t.metadata {
            let m = match self.file.metadata.get(i.as_u30() as usize) {
                Some(m) => m,
                None => continue,
            };
            let label = self.string(m.name);
            if label.starts_with("__go_to") {
                continue;
            }

            let items: Vec<String> = m.items.iter().map(|x| {
                let (k, v) = (self.string(x.key), super::print::quote(&self.string(x.value)));

                match k.is_empty() {
                    true => v,
                    false => format!("{k}={v}"),
                }
            }).collect();
            let tail = match items.is_empty() {
                true => String::new(),
                false => format!("({})", items.join(", ")),
            };
            out.push_str(&format!("[{label}{tail}]\n"));
        }
    }

    fn member(&self, t: &Trait, stat: &str, this: &str) -> Option<Member> {
        let mut prefix = String::new();
        self.metadata(t, &mut prefix);
        if t.is_override {
            prefix.push_str("override ");
        }

        prefix.push_str(&self.access_word(t.name));
        prefix.push_str(stat);
        let short = self.local_name(t.name);
        let field = |word: &str, kind: Index<Multiname>, value: &Option<swf::avm2::types::DefaultValue>| Member::Field { prefix: format!("{prefix}{word} "), name: short.clone(), kind: Some(self.type_name(kind)), value: value.as_ref().map(|v| self.default_value(v)) };
        let method = |m, n: String| Member::Method { prefix: with_final(&prefix, t.is_final && stat.is_empty()), func: self.function_in(m, &n, this), bodiless: false };
        let out = match &t.kind {
            TraitKind::Slot { type_name, value, .. } => field("var", *type_name, value),
            TraitKind::Const { type_name, value, .. } => field("const", *type_name, value),
            TraitKind::Method { method: m, .. } => method(*m, short),
            TraitKind::Getter { method: m, .. } => method(*m, format!("get {short}")),
            TraitKind::Setter { method: m, .. } => method(*m, format!("set {short}")),
            TraitKind::Function { function, .. } => method(*function, short),
            TraitKind::Class { .. } => return None,
        };

        Some(out)
    }
}

fn with_final(prefix: &str, on: bool) -> String {
    match on {
        true => match prefix.rsplit_once('\n') {
            Some((meta, rest)) => format!("{meta}\nfinal {rest}"),
            None => format!("final {prefix}"),
        },
        false => prefix.to_string(),
    }
}

fn split(list: Vec<Member>) -> (Vec<Member>, Vec<Member>) {
    list.into_iter().partition(|m| matches!(m, Member::Field { .. }))
}

fn mark_bodiless(list: &mut [Member]) {
    for m in list {
        if let Member::Method { prefix, bodiless, .. } = m {
            *bodiless = true;
            prefix.clear();
        }
    }
}

fn fill(fields: &mut [Member], n: &str, v: &Expr) -> bool {
    fields.iter_mut().any(|m| match m {
        Member::Field { name, value: value @ None, .. } if name == n => {
            *value = Some(v.clone());

            true
        }
        Member::Field { name, value: Some(old), .. } => name == n && old == v,
        _ => false,
    })
}

fn lift_values(setup: &mut Vec<Stmt>, fields: &mut [Member], short: &str) {
    let mut open = true;
    setup.retain(|s| {
        let lifted = match s {
            Stmt::Expr(Expr::Assign("=", to, v)) if open => match &**to {
                Expr::Name(n) => fill(fields, n, v),
                Expr::Member(obj, n) if **obj == name(short) || **obj == name("this") => fill(fields, n, v),
                _ => false,
            },
            _ => false,
        };
        open &= lifted;

        !lifted
    });
}

fn lift_fields(ctor: &mut Function, fields: &mut [Member]) {
    let at = ctor.body.iter().position(|s| matches!(s, Stmt::Expr(Expr::Call(f, _)) if **f == name("super"))).unwrap_or(0);
    let params: Vec<String> = ctor.params.iter().map(|p| p.name.clone()).collect();
    let mut head: Vec<Stmt> = ctor.body.drain(..at).collect();
    head.retain(|s| match s {
        Stmt::Expr(Expr::Assign("=", to, v)) if !params.iter().any(|p| v.count_name(p) > 0) => match &**to {
            Expr::Member(obj, n) if **obj == name("this") => !fill(fields, n, v),
            _ => true,
        },
        _ => true,
    });
    ctor.body.splice(0..0, head);
}

impl Abc {
    pub fn methods_of(&self, unit: &Unit) -> Vec<(String, Index<swf::avm2::types::Method>)> {
        let item = &self.file.scripts[unit.script].traits[unit.item];
        let idx = match &item.kind {
            TraitKind::Class { class, .. } => class.as_u30() as usize,
            TraitKind::Method { method, .. } | TraitKind::Getter { method, .. } | TraitKind::Setter { method, .. } => return vec![(self.local_name(item.name), *method)],
            TraitKind::Function { function, .. } => return vec![(self.local_name(item.name), *function)],
            _ => return vec![("script init".into(), self.file.scripts[unit.script].init_method)],
        };
        let inst = &self.file.instances[idx];
        let class = &self.file.classes[idx];
        let pick = |t: &Trait, pre: &str| match &t.kind {
            TraitKind::Method { method, .. } => Some((format!("{pre}{}", self.local_name(t.name)), *method)),
            TraitKind::Getter { method, .. } => Some((format!("{pre}get {}", self.local_name(t.name)), *method)),
            TraitKind::Setter { method, .. } => Some((format!("{pre}set {}", self.local_name(t.name)), *method)),
            _ => None,
        };
        let mut out = vec![("constructor".to_string(), inst.init_method), ("static init".to_string(), class.init_method)];
        out.extend(inst.traits.iter().filter_map(|t| pick(t, "")));
        out.extend(class.traits.iter().filter_map(|t| pick(t, "static ")));

        out
    }
}
