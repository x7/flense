use std::collections::BTreeSet;

use super::ast::{Expr, Stmt, name, walk_exprs};
use super::avm1::PROPS;
use super::class::{ClassDef, Member};
use super::print::{Printer, source, text};

pub fn script(linkage: Option<&str>, body: Vec<Stmt>) -> String {
    let path = match linkage.and_then(|l| l.strip_prefix("__Packages.")) {
        Some(p) => p,
        None => return source(&body),
    };

    match rebuild(path, &body) {
        Some(class) => {
            let mut p = Printer::new();
            class.print(&mut p);

            p.out
        }
        None => source(&body),
    }
}

fn guard_path(e: &Expr) -> Option<String> {
    match e {
        Expr::Unary("!", inner) => Some(text(inner).trim_start_matches("_global.").to_string()),
        _ => None,
    }
}

fn find_body<'a>(path: &str, body: &'a [Stmt]) -> Option<&'a [Stmt]> {
    body.iter().find_map(|s| match s {
        Stmt::If(test, inner, _) if guard_path(test).as_deref() == Some(path) => Some(inner.as_slice()),
        _ => None,
    })
}

#[derive(Default)]
struct Names {
    class: Vec<String>,
    proto: Vec<String>,
}

enum Place {
    Static(String),
    Instance(String),
}

impl Names {
    fn is_class(&self, e: &Expr) -> bool {
        self.class.contains(&text(e).trim_start_matches("_global.").to_string())
    }

    fn is_proto(&self, e: &Expr) -> bool {
        match e {
            Expr::Member(c, f) if f == "prototype" && self.is_class(c) => true,
            other => self.proto.contains(&text(other)),
        }
    }

    fn place(&self, target: &Expr) -> Option<Place> {
        let (obj, field) = match target {
            Expr::Member(o, f) => (o, f.clone()),
            Expr::Index(o, k) => match &**k {
                Expr::Str(s) => (o, s.clone()),
                _ => return None,
            },
            _ => return None,
        };
        if self.is_proto(obj) {
            return Some(Place::Instance(field));
        }

        self.is_class(obj).then_some(Place::Static(field))
    }
}

struct Build {
    names: Names,
    ctor: Option<Member>,
    parent: Option<String>,
    interfaces: Vec<String>,
    fields: Vec<Member>,
    methods: Vec<Member>,
    known: BTreeSet<String>,
}

fn rebuild(path: &str, body: &[Stmt]) -> Option<ClassDef> {
    let inner = find_body(path, body)?;
    let mut b = Build { names: Names { class: vec![path.to_string()], proto: Vec::new() }, ctor: None, parent: None, interfaces: Vec::new(), fields: Vec::new(), methods: Vec::new(), known: BTreeSet::new() };
    let mut extra = Vec::new();
    let mut used = BTreeSet::new();
    for s in inner {
        if !b.take(path, s, &mut used) {
            extra.push(s.clone());
        }
    }

    let interface = b.ctor.is_none() && b.fields.is_empty() && b.methods.is_empty();
    let mut header = match interface {
        true => format!("interface {path}"),
        false => format!("class {path}"),
    };
    if let Some(p) = &b.parent {
        header.push_str(&format!(" extends {p}"));
    }

    if !b.interfaces.is_empty() {
        header.push_str(&format!(" implements {}", b.interfaces.join(", ")));
    }

    let missing = used.into_iter().filter(|n| !b.known.contains(n) && !PROPS.contains(&n.as_str()) && !n.starts_with("on") && !n.starts_with("__"));
    let mut members: Vec<Member> = missing.map(|n| Member::Field { prefix: "var ".into(), name: n, kind: None, value: None }).collect();
    members.append(&mut b.fields);
    members.extend(b.ctor);
    members.append(&mut b.methods);
    if !extra.is_empty() {
        members.push(Member::Code(extra));
    }

    Some(ClassDef { header, members })
}

impl Build {
    fn take(&mut self, path: &str, s: &Stmt, used: &mut BTreeSet<String>) -> bool {
        match s {
            Stmt::Var(_, _, None) => true,
            Stmt::Var(n, _, Some(v)) => self.assign(path, &name(n.clone()), v, used),
            Stmt::Expr(Expr::Assign("=", to, v)) => self.assign(path, to, v, used),
            Stmt::Expr(Expr::Call(f, args)) => self.call(f, args),
            _ => false,
        }
    }

    fn call(&mut self, f: &Expr, args: &[Expr]) -> bool {
        match (f, args) {
            (Expr::Name(n), [_, parent]) if n == "extends" => {
                self.parent = Some(text(parent));

                true
            }
            (Expr::Name(n), [_, rest @ ..]) if n == "implements" => {
                self.interfaces = rest.iter().map(text).collect();

                true
            }
            (Expr::Name(n), _) if n == "ASSetPropFlags" => true,
            (Expr::Member(_, m), [Expr::Str(prop), ..]) if m == "addProperty" => {
                self.known.insert(prop.clone());

                true
            }
            _ => false,
        }
    }

    fn assign(&mut self, path: &str, to: &Expr, value: &Expr, used: &mut BTreeSet<String>) -> bool {
        let mut targets = vec![to];
        let mut v = value;
        while let Expr::Assign("=", t, next) = v {
            targets.push(t);
            v = next;
        }

        if let Expr::Member(inner, f) = v
            && f == "prototype"
        {
            if let Expr::Assign("=", t, next) = &**inner {
                self.constructor(path, &[t], next, used);
            }

            self.names.proto.extend(targets.iter().map(|t| text(t)));
            return true;
        }

        if targets.iter().any(|t| self.names.is_proto(t)) {
            if let Expr::New(p, args) = v
                && args.is_empty()
                && self.parent.is_none()
            {
                self.parent = Some(text(p));
            }

            self.names.proto.extend(targets.iter().map(|t| text(t)));
            return true;
        }

        if targets.iter().any(|t| self.names.is_class(t)) {
            return self.constructor(path, &targets, v, used);
        }

        let place = match self.names.place(to) {
            Some(p) => p,
            None => return false,
        };
        self.member(place, v, used);

        true
    }

    fn constructor(&mut self, path: &str, targets: &[&Expr], v: &Expr, used: &mut BTreeSet<String>) -> bool {
        self.names.class.extend(targets.iter().map(|t| text(t)));
        let mut func = match v {
            Expr::Func(f) => (**f).clone(),
            _ => return false,
        };
        collect_fields(&func.body, used);
        let bare_super = matches!(func.body.as_slice(), [Stmt::Expr(Expr::Call(f, args))] if **f == name("super") && args.is_empty());
        let empty = func.params.is_empty() && (func.body.is_empty() || bare_super);
        func.name = path.rsplit('.').next().unwrap_or(path).to_string();
        self.known.insert(func.name.clone());
        if !empty || self.ctor.is_none() {
            self.ctor = Some(Member::Method { prefix: String::new(), func, bodiless: false });
        }

        true
    }

    fn member(&mut self, place: Place, v: &Expr, used: &mut BTreeSet<String>) {
        let (prefix, field) = match place {
            Place::Static(f) => ("static ", f),
            Place::Instance(f) => ("", f),
        };
        self.known.insert(field.clone());
        let mut func = match v {
            Expr::Func(f) => (**f).clone(),
            other => {
                self.fields.push(Member::Field { prefix: format!("{prefix}var "), name: field, kind: None, value: Some(other.clone()) });
                return;
            }
        };
        collect_fields(&func.body, used);
        func.name = match (field.strip_prefix("__get__"), field.strip_prefix("__set__")) {
            (Some(n), _) => format!("get {n}"),
            (_, Some(n)) => {
                let echoes = matches!(func.body.last(), Some(Stmt::Return(Some(e))) if text(e).ends_with(&format!("__get__{n}()")));
                if echoes {
                    func.body.pop();
                }

                format!("set {n}")
            }
            _ => field,
        };
        fix_accessors(&mut func.body);
        self.methods.push(Member::Method { prefix: prefix.to_string(), func, bodiless: false });
    }
}

fn collect_fields(body: &[Stmt], used: &mut BTreeSet<String>) {
    let mut copy = body.to_vec();
    walk_exprs(&mut copy, &mut |e| {
        if let Expr::Assign(_, to, _) = e
            && let Expr::Member(obj, f) = &**to
            && **obj == name("this")
        {
            used.insert(f.clone());
        }
    });
}

fn fix_accessors(body: &mut [Stmt]) {
    walk_exprs(body, &mut |e| {
        let next = match e {
            Expr::Call(f, args) => match (&**f, args.as_mut_slice()) {
                (Expr::Member(obj, n), []) if n.starts_with("__get__") => Expr::Member(obj.clone(), n[7..].to_string()),
                (Expr::Member(obj, n), [v]) if n.starts_with("__set__") => super::ast::assign(Expr::Member(obj.clone(), n[7..].to_string()), v.clone()),
                _ => return,
            },
            _ => return,
        };
        *e = next;
    });
}
