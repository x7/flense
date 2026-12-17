use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, anyhow, bail};
use swf::avm2::types::{Index, Method, MethodBody, MethodFlags, MethodParam, Namespace, Trait, TraitKind};

use super::ast::{Case, Catch, Expr, Function, Label, Stmt, binary, name, walk_exprs};
use super::names3::Names;
use super::pcode3::assemble;
use super::print::quote;

#[derive(Clone, Debug)]
enum Place {
    Reg(u32),
    Slot(usize, u32),
    Scoped(u32),
}

#[derive(Clone, Debug)]
struct Var {
    name: String,
    place: Place,
    kind: String,
}

enum Scope {
    This,
    Held(u32),
    With(u32),
}

#[derive(Clone)]
enum Exit {
    Return(Option<u32>),
    Jump { to: String, frames: usize, scopes: usize, temps: usize },
}

struct Frame {
    label: Label,
    brk: Option<String>,
    cont: Option<String>,
    quiet: bool,
    fin: Option<String>,
    exits: Vec<Exit>,
    scopes: usize,
    temps: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Job {
    #[default]
    Plain,
    Setup,
}

#[derive(Default)]
pub struct Spec {
    pub job: Job,
    pub inits: Vec<(String, Expr)>,
    pub outer: HashMap<String, String>,
    pub scope: u32,
    pub ctor: bool,
}

struct Gen<'a, 'b> {
    names: &'a mut Names<'b>,
    out: Vec<String>,
    tries: Vec<String>,
    depth: i32,
    peak: i32,
    scopes: Vec<Scope>,
    widest: usize,
    vars: Vec<Var>,
    next: u32,
    free: Vec<u32>,
    live: Vec<u32>,
    frames: Vec<Frame>,
    labels: usize,
    job: Job,
    base_scope: u32,
    traits: Vec<Trait>,
    args: Option<u32>,
    used_args: bool,
}

fn compare(op: &str, want: bool) -> Option<&'static str> {
    Some(match (op, want) {
        ("==", true) | ("!=", false) => "ifeq",
        ("==", false) | ("!=", true) => "ifne",
        ("===", true) | ("!==", false) => "ifstricteq",
        ("===", false) | ("!==", true) => "ifstrictne",
        ("<", true) => "iflt",
        ("<", false) => "ifnlt",
        ("<=", true) => "ifle",
        ("<=", false) => "ifnle",
        (">", true) => "ifgt",
        (">", false) => "ifngt",
        (">=", true) => "ifge",
        (">=", false) => "ifnge",
        _ => return None,
    })
}

fn operation(op: &str) -> Option<&'static str> {
    Some(match op {
        "+" => "add",
        "-" => "subtract",
        "*" => "multiply",
        "/" => "divide",
        "%" => "modulo",
        "&" => "bitand",
        "|" => "bitor",
        "^" => "bitxor",
        "<<" => "lshift",
        ">>" => "rshift",
        ">>>" => "urshift",
        "==" => "equals",
        "===" => "strictequals",
        "<" => "lessthan",
        "<=" => "lessequals",
        ">" => "greaterthan",
        ">=" => "greaterequals",
        "in" => "in",
        "instanceof" => "instanceof",
        "is" => "istypelate",
        "as" => "astypelate",
        _ => return None,
    })
}

fn declared(body: &mut [Stmt], out: &mut Vec<(String, String)>) {
    let mut add = |n: &str, k: &Option<String>| {
        if !out.iter().any(|(o, _)| o == n) {
            out.push((n.to_string(), k.clone().unwrap_or_else(|| "*".into())));
        }
    };
    for s in body {
        match s {
            Stmt::Var(n, k, _) => add(n, k),
            Stmt::ForIn { declare: true, key: Expr::Name(n), kind, .. } => add(n, kind),
            Stmt::Func(f) => {
                add(&f.name, &Some("Function".into()));
                continue;
            }
            _ => {}
        }

        s.bodies(&mut |b| {
            let mut inner = Vec::new();
            declared(b, &mut inner);
            inner.iter().for_each(|(n, k)| add(n, &Some(k.clone())));
        });
    }
}

fn names_of(body: &mut [Stmt], out: &mut BTreeSet<String>) {
    walk_exprs(body, &mut |e| {
        if let Expr::Name(n) = e {
            out.insert(n.clone());
        }
    });
}

fn inner_names(body: &mut [Stmt], out: &mut BTreeSet<String>) {
    for s in body.iter_mut() {
        if let Stmt::Func(f) = s {
            names_of(&mut f.body, out);
            continue;
        }

        s.own_exprs(&mut |e| e.walk(&mut |x| {
            if let Expr::Func(f) = x {
                names_of(&mut f.body, out);
            }
        }));
        s.bodies(&mut |b| inner_names(b, out));
    }
}

fn has_functions(body: &mut [Stmt]) -> bool {
    let mut hit = false;
    for s in body.iter_mut() {
        hit |= matches!(s, Stmt::Func(_));
        s.own_exprs(&mut |e| e.walk(&mut |x| hit |= matches!(x, Expr::Func(_))));
        s.bodies(&mut |b| hit |= has_functions(b));
    }

    hit
}

fn early(body: &[Stmt], n: &str) -> bool {
    for s in body {
        let sets = match s {
            Stmt::Var(v, _, Some(_)) => v == n,
            Stmt::For(_, init, ..) => init.iter().any(|i| matches!(i, Stmt::Var(v, _, Some(_)) if v == n)),
            _ => false,
        };
        if sets {
            return true;
        }

        let mut used = BTreeSet::new();
        names_of(&mut [s.clone()], &mut used);
        if used.contains(n) {
            return false;
        }

        let mut inside = Vec::new();
        declared(&mut [s.clone()], &mut inside);
        if inside.iter().any(|(v, _)| v == n) {
            return false;
        }
    }

    false
}

fn flat(e: &Expr) -> Option<Vec<String>> {
    match e {
        Expr::Name(n) => Some(vec![n.clone()]),
        Expr::Member(a, n) => {
            let mut out = flat(a)?;
            out.push(n.clone());

            Some(out)
        }
        _ => None,
    }
}

fn is_super(e: &Expr) -> bool {
    *e == name("super")
}

fn slot_of(n: &str) -> Option<u32> {
    n.strip_prefix("slot")?.parse().ok()
}

impl Gen<'_, '_> {
    fn emit(&mut self, text: impl Into<String>, change: i32) {
        self.out.push(text.into());
        self.depth += change;
        self.peak = self.peak.max(self.depth);
    }

    fn fresh(&mut self) -> String {
        self.labels += 1;

        format!("L{}", self.labels)
    }

    fn mark(&mut self, l: &str) {
        self.out.push(format!("{l}:"));
    }

    fn land(&mut self, l: &str) {
        self.mark(l);
        self.emit("label", 0);
    }

    fn temp(&mut self) -> u32 {
        let r = self.free.pop().unwrap_or_else(|| {
            self.next += 1;

            self.next - 1
        });
        self.live.push(r);

        r
    }

    fn drop(&mut self, r: u32) {
        self.emit(format!("kill {r}"), 0);
        self.live.retain(|l| *l != r);
        self.free.push(r);
    }

    fn kill_to(&mut self, n: usize) {
        for r in self.live.split_off(n.min(self.live.len())) {
            self.emit(format!("kill {r}"), 0);
        }
    }

    fn get(&mut self, r: u32) {
        self.emit(format!("getlocal {r}"), 1);
    }

    fn set(&mut self, r: u32) {
        self.emit(format!("setlocal {r}"), -1);
    }

    fn scope(&mut self, s: Scope) {
        self.scopes.push(s);
        self.widest = self.widest.max(self.scopes.len());
    }

    fn rescope(&mut self) {
        let lines: Vec<(String, &str)> = self.scopes.iter().map(|s| match s {
            Scope::This => ("getlocal0".to_string(), "pushscope"),
            Scope::Held(r) => (format!("getlocal {r}"), "pushscope"),
            Scope::With(r) => (format!("getlocal {r}"), "pushwith"),
        }).collect();
        for (get, push) in lines {
            self.emit(get, 1);
            self.emit(push, -1);
        }
    }

    fn unscope(&mut self, to: usize) {
        for _ in to..self.scopes.len() {
            self.emit("popscope", 0);
        }
    }

    fn find(&self, n: &str) -> Option<Var> {
        self.vars.iter().rev().find(|v| v.name == n).cloned()
    }

    fn kind(&self, e: &Expr) -> String {
        match e {
            Expr::Name(n) => self.find(n).map(|v| v.kind).unwrap_or_else(|| "*".into()),
            Expr::Int(n) if i32::try_from(*n).is_ok() => "int".into(),
            Expr::Int(n) if u32::try_from(*n).is_ok() => "uint".into(),
            Expr::Int(_) => "Number".into(),
            Expr::Str(_) => "String".into(),
            Expr::Lit(s) if s == "true" || s == "false" => "Boolean".into(),
            Expr::Binary("==" | "!=" | "===" | "!==" | "<" | ">" | "<=" | ">=" | "is" | "in" | "instanceof", ..) | Expr::Unary("!", _) => "Boolean".into(),
            Expr::Binary("-" | "*" | "/" | "%", ..) => "Number".into(),
            _ => "*".into(),
        }
    }

    fn coerce(&mut self, from: &str, to: &str) -> Result<()> {
        if from == to && from != "*" {
            return Ok(());
        }

        let op = match to {
            "int" => "convert_i",
            "uint" => "convert_u",
            "Number" => "convert_d",
            "Boolean" => "convert_b",
            "String" => "coerce_s",
            "*" | "void" => "coerce_a",
            other => {
                let i = self.names.kind(other)?;
                self.emit(format!("coerce #{i}"), 0);

                return Ok(());
            }
        };
        self.emit(op, 0);

        Ok(())
    }

    fn store_var(&mut self, v: &Var) {
        match v.place {
            Place::Reg(r) => self.set(r),
            Place::Slot(scope, slot) => {
                self.emit(format!("getscopeobject {scope}"), 1);
                self.emit("swap", 0);
                self.emit(format!("setslot {slot}"), -2);
            }
            Place::Scoped(m) => {
                self.emit(format!("findproperty #{m}"), 1);
                self.emit("swap", 0);
                self.emit(format!("setproperty #{m}"), -2);
            }
        }
    }

    fn load_var(&mut self, v: &Var) {
        match v.place {
            Place::Reg(r) => self.get(r),
            Place::Slot(scope, slot) => {
                self.emit(format!("getscopeobject {scope}"), 1);
                self.emit(format!("getslot {slot}"), 0);
            }
            Place::Scoped(m) => {
                self.emit(format!("findpropstrict #{m}"), 1);
                self.emit(format!("getproperty #{m}"), 0);
            }
        }
    }

    fn load_name(&mut self, n: &str) -> Result<()> {
        if n == "this" {
            self.emit("getlocal0", 1);

            return Ok(());
        }

        if let Some(v) = self.find(n) {
            self.load_var(&v);

            return Ok(());
        }

        if n == "arguments"
            && let Some(r) = self.args
        {
            self.used_args = true;
            self.get(r);

            return Ok(());
        }

        let within = self.scopes.iter().any(|s| matches!(s, Scope::With(_)));
        let odd = !(within && n.starts_with('@')) && ["_stack", "global", "@"].iter().any(|p| n.strip_prefix(p).is_some_and(|r| *p == "@" || r.trim_end_matches('_').parse::<u32>().is_ok()));
        if odd {
            bail!("this method has code that has no ActionScript form ({n}), edit its P-code instead");
        }

        let (i, class) = self.names.lexical(n);
        match class {
            true => self.emit(format!("getlex #{i}"), 1),
            false => {
                self.emit(format!("findpropstrict #{i}"), 1);
                self.emit(format!("getproperty #{i}"), 0);
            }
        }

        Ok(())
    }

    fn on_this(&self, e: &Expr) -> bool {
        matches!(e, Expr::Name(n) if n == "this" || *n == self.names.short)
    }

    fn package(&mut self, e: &Expr) -> Option<u32> {
        let parts = flat(e)?;
        let local = parts.len() < 2 || self.find(&parts[0]).is_some() || parts[0] == "this" || self.names.own.contains_key(&parts[0]) || self.names.imports.contains_key(&parts[0]);

        match local {
            true => None,
            false => self.names.path(&parts),
        }
    }

    fn values(&mut self, list: &[Expr]) -> Result<()> {
        list.iter().try_for_each(|e| self.value(e))
    }

    fn number(&mut self, n: i64) {
        let text = match n {
            -128..=127 => format!("pushbyte {n}"),
            -32768..=32767 => format!("pushshort {n}"),
            n if i32::try_from(n).is_ok() => format!("pushint {n}"),
            n if u32::try_from(n).is_ok() => format!("pushuint {n}"),
            n => format!("pushdouble {:?}", n as f64),
        };
        self.emit(text, 1);
    }

    fn literal(&mut self, s: &str) -> Result<()> {
        let word = match s {
            "true" => "pushtrue",
            "false" => "pushfalse",
            "null" => "pushnull",
            "undefined" => "pushundefined",
            "NaN" => "pushnan",
            other => {
                let v: f64 = other.parse().map_err(|_| anyhow!("{other} is not a value"))?;
                self.emit(format!("pushdouble {v:?}"), 1);

                return Ok(());
            }
        };
        self.emit(word, 1);

        Ok(())
    }

    fn value(&mut self, e: &Expr) -> Result<()> {
        match e {
            Expr::Int(n) => self.number(*n),
            Expr::Str(s) => self.emit(format!("pushstring {}", quote(s)), 1),
            Expr::Lit(s) => self.literal(s)?,
            Expr::Name(n) => self.load_name(n)?,
            Expr::Member(obj, n) => self.member(e, obj, n)?,
            Expr::Index(obj, key) => {
                self.value(obj)?;
                self.value(key)?;
                let i = self.names.late();
                self.emit(format!("getproperty #{i}"), -1);
            }
            Expr::Call(f, list) => self.call(f, list, true)?,
            Expr::New(f, list) => self.construct(f, list)?,
            Expr::Unary(op, a) => self.unary(op, a)?,
            Expr::Post(a, op) => self.bump(a, op, Some(false))?,
            Expr::Binary(op, a, b) => self.binary(op, a, b)?,
            Expr::Assign(op, to, v) => self.assign(op, to, v, true)?,
            Expr::Cond(test, yes, no) => {
                let (other, end) = (self.fresh(), self.fresh());
                self.test(test, false, &other)?;
                let same = self.kind(yes) == self.kind(no) && self.kind(yes) != "*";
                self.value(yes)?;
                if !same {
                    self.emit("coerce_a", 0);
                }

                self.emit(format!("jump {end}"), -1);
                self.mark(&other);
                self.value(no)?;
                if !same {
                    self.emit("coerce_a", 0);
                }

                self.mark(&end);
            }
            Expr::Array(list) => {
                self.values(list)?;
                self.emit(format!("newarray {}", list.len()), 1 - list.len() as i32);
            }
            Expr::Object(list) => {
                for (k, v) in list {
                    self.value(k)?;
                    self.value(v)?;
                }

                self.emit(format!("newobject {}", list.len()), 1 - 2 * list.len() as i32);
            }
            Expr::Func(f) => self.function(f)?,
            Expr::Generic(base, kinds) => {
                self.value(base)?;
                for k in kinds {
                    self.type_value(&super::print::text(k))?;
                }

                self.emit(format!("applytype {}", kinds.len()), -(kinds.len() as i32));
            }
            other => bail!("{} can't be compiled", super::print::text(other)),
        }

        Ok(())
    }

    fn type_value(&mut self, t: &str) -> Result<()> {
        if t == "*" {
            self.emit("pushnull", 1);

            return Ok(());
        }

        if let Some((base, inner)) = t.strip_suffix('>').and_then(|t| t.split_once(".<")) {
            let base = match base {
                "Vector" => "__AS3__.vec.Vector",
                b => b,
            };
            let i = self.names.kind(base)?;
            self.emit(format!("getlex #{i}"), 1);
            self.type_value(inner)?;
            self.emit("applytype 1", -1);

            return Ok(());
        }

        let i = self.names.kind(t)?;
        self.emit(format!("getlex #{i}"), 1);

        Ok(())
    }

    fn member(&mut self, whole: &Expr, obj: &Expr, n: &str) -> Result<()> {
        if let Some(i) = self.package(whole) {
            self.emit(format!("getlex #{i}"), 1);

            return Ok(());
        }

        if is_super(obj) {
            let i = self.names.field(n, true);
            self.emit("getlocal0", 1);
            self.emit(format!("getsuper #{i}"), 0);

            return Ok(());
        }

        self.value(obj)?;
        if let Some(deep) = n.strip_prefix('.') {
            let i = self.names.field(deep, false);
            self.emit(format!("getdescendants #{i}"), 0);

            return Ok(());
        }

        if let Some(s) = slot_of(n) {
            self.emit(format!("getslot {s}"), 0);

            return Ok(());
        }

        let mine = self.on_this(obj);
        let i = self.names.field(n, mine);
        self.emit(format!("getproperty #{i}"), 0);

        Ok(())
    }

    fn finish_call(&mut self, op: &str, i: u32, n: i32, extra: i32, keep: bool) {
        let (word, left) = match (op, keep) {
            ("callproperty", false) => ("callpropvoid", 0),
            ("callsuper", false) => ("callsupervoid", 0),
            (op, _) => (op, 1),
        };
        self.emit(format!("{word} #{i}, {n}"), left - n - extra);
    }

    fn call(&mut self, f: &Expr, list: &[Expr], keep: bool) -> Result<()> {
        let n = list.len() as i32;
        match f {
            Expr::Name(s) if s == "super" => {
                self.emit("getlocal0", 1);
                self.values(list)?;
                self.emit(format!("constructsuper {n}"), -1 - n);
                if keep {
                    self.emit("pushundefined", 1);
                }

                return Ok(());
            }
            Expr::Name(s) if self.find(s).is_none() && s != "this" => {
                if self.intrinsic(s, list, keep)? {
                    return Ok(());
                }

                let i = self.names.lexical(s).0;
                self.emit(format!("findpropstrict #{i}"), 1);
                self.values(list)?;
                self.finish_call("callproperty", i, n, 1, keep);

                return Ok(());
            }
            Expr::Member(obj, m) if is_super(obj) => {
                let i = self.names.field(m, true);
                self.emit("getlocal0", 1);
                self.values(list)?;
                self.finish_call("callsuper", i, n, 1, keep);

                return Ok(());
            }
            Expr::Member(obj, m) if m == "@filter" => {
                self.filter(obj, &list[0])?;
                if !keep {
                    self.emit("pop", -1);
                }

                return Ok(());
            }
            Expr::Member(obj, m) if !m.starts_with('.') => {
                let mut path = None;
                if let Some(p) = flat(f).filter(|p| p.len() > 1) {
                    path = self.package(f).filter(|_| p.len() > 1);
                }

                if let Some(i) = path {
                    self.emit(format!("findpropstrict #{i}"), 1);
                    self.values(list)?;
                    self.finish_call("callproperty", i, n, 1, keep);

                    return Ok(());
                }

                let odd = m.strip_prefix("method").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
                let mine = self.on_this(obj);
                let i = self.names.field(m, mine);
                if odd && !self.names.own.contains_key(m) {
                    bail!("{m} is called by number, edit the P-code of this method instead");
                }

                self.value(obj)?;
                self.values(list)?;
                self.finish_call("callproperty", i, n, 1, keep);

                return Ok(());
            }
            Expr::Index(obj, key) => {
                self.value(obj)?;
                self.value(key)?;
                self.values(list)?;
                let i = self.names.late();
                self.finish_call("callproperty", i, n, 2, keep);

                return Ok(());
            }
            _ => {}
        }

        self.value(f)?;
        self.emit("pushnull", 1);
        self.values(list)?;
        self.emit(format!("call {n}"), -1 - n);
        if !keep {
            self.emit("pop", -1);
        }

        Ok(())
    }

    fn intrinsic(&mut self, n: &str, list: &[Expr], keep: bool) -> Result<bool> {
        let free = !self.names.own.contains_key(n);
        let reads = ["li8", "li16", "li32", "lf32", "lf64", "sxi1", "sxi8", "sxi16"].contains(&n);
        if free && list.len() == 1 && reads {
            self.value(&list[0])?;
            self.emit(n, 0);
            if !keep {
                self.emit("pop", -1);
            }

            return Ok(true);
        }

        let writes = ["si8", "si16", "si32", "sf32", "sf64"].contains(&n);
        if free && list.len() == 2 && writes && !keep {
            self.values(list)?;
            self.emit(n, -2);

            return Ok(true);
        }

        if matches!(n, "hasnext" | "nextname" | "nextvalue") && free {
            bail!("this loop could not be turned into ActionScript, edit the P-code of this method instead");
        }

        Ok(false)
    }

    fn construct(&mut self, f: &Expr, list: &[Expr]) -> Result<()> {
        let n = list.len() as i32;
        let named = match f {
            Expr::Name(s) if self.find(s).is_none() && s != "this" => Some(self.names.lexical(s).0),
            Expr::Member(..) => self.package(f),
            _ => None,
        };
        if let Some(i) = named {
            self.emit(format!("findpropstrict #{i}"), 1);
            self.values(list)?;
            self.emit(format!("constructprop #{i}, {n}"), -n);

            return Ok(());
        }

        if let Expr::Member(obj, m) = f
            && !is_super(obj)
        {
            let mine = self.on_this(obj);
            let i = self.names.field(m, mine);
            self.value(obj)?;
            self.values(list)?;
            self.emit(format!("constructprop #{i}, {n}"), -n);

            return Ok(());
        }

        match f {
            Expr::Generic(..) => self.type_value(&super::print::text(f))?,
            _ => self.value(f)?,
        }

        self.values(list)?;
        self.emit(format!("construct {n}"), -n);

        Ok(())
    }

    fn unary(&mut self, op: &str, a: &Expr) -> Result<()> {
        match op {
            "++" | "--" => return self.bump(a, op, Some(true)),
            "delete" => return self.delete(a),
            "void" => {
                self.value(a)?;
                self.emit("pop", -1);
                self.emit("pushundefined", 1);

                return Ok(());
            }
            _ => {}
        }

        self.value(a)?;
        self.emit(match op {
            "!" => "not",
            "-" => "negate",
            "~" => "bitnot",
            "typeof" => "typeof",
            other => bail!("{other} can't be used here"),
        }, 0);

        Ok(())
    }

    fn delete(&mut self, a: &Expr) -> Result<()> {
        match a {
            Expr::Member(obj, n) => {
                let mine = self.on_this(obj);
                let i = self.names.field(n, mine);
                self.value(obj)?;
                self.emit(format!("deleteproperty #{i}"), 0);
            }
            Expr::Index(obj, key) => {
                let i = self.names.late();
                self.value(obj)?;
                self.value(key)?;
                self.emit(format!("deleteproperty #{i}"), -1);
            }
            _ => bail!("only properties can be deleted"),
        }

        Ok(())
    }

    fn binary(&mut self, op: &str, a: &Expr, b: &Expr) -> Result<()> {
        if matches!(op, "&&" | "||") {
            let end = self.fresh();
            let same = self.kind(a) == self.kind(b) && self.kind(a) != "*";
            self.value(a)?;
            if !same {
                self.emit("coerce_a", 0);
            }

            self.emit("dup", 1);
            self.emit(format!("{} {end}", match op {
                "&&" => "iffalse",
                _ => "iftrue",
            }), -1);
            self.emit("pop", -1);
            self.value(b)?;
            if !same {
                self.emit("coerce_a", 0);
            }

            self.mark(&end);

            return Ok(());
        }

        self.value(a)?;
        match (op, b) {
            ("is" | "as", Expr::Name(n)) if self.find(n).is_none() => self.type_or_value(n)?,
            ("is" | "as", Expr::Generic(..)) => self.type_value(&super::print::text(b))?,
            _ => self.value(b)?,
        }

        let turned = match op {
            "!=" => Some("equals"),
            "!==" => Some("strictequals"),
            _ => None,
        };
        let word = turned.or_else(|| operation(op)).ok_or_else(|| anyhow!("{op} is not an AS3 operator"))?;
        self.emit(word, -1);
        if turned.is_some() {
            self.emit("not", 0);
        }

        Ok(())
    }

    fn type_or_value(&mut self, n: &str) -> Result<()> {
        match self.names.own.contains_key(n) {
            true => self.load_name(n),
            false => match self.names.kind(n) {
                Ok(i) => {
                    self.emit(format!("getlex #{i}"), 1);

                    Ok(())
                }
                Err(_) => self.load_name(n),
            },
        }
    }

    fn assign(&mut self, op: &str, to: &Expr, v: &Expr, keep: bool) -> Result<()> {
        let short = op.strip_suffix('=').unwrap_or("");
        if let Expr::Name(n) = to
            && let Some(var) = self.find(n)
        {
            let full = match short {
                "" => v.clone(),
                o => binary(operation(o).map(|_| leak(o)).ok_or_else(|| anyhow!("{op} is not an AS3 operator"))?, to.clone(), v.clone()),
            };
            self.value(&full)?;
            if !matches!(var.place, Place::Reg(_)) {
                return self.keep_var(&var, keep);
            }

            let from = match full {
                Expr::Name(_) => String::new(),
                _ => self.kind(&full),
            };
            self.coerce(&from, &var.kind)?;
            if keep {
                self.emit("dup", 1);
            }

            self.store_var(&var);

            return Ok(());
        }

        let t = self.target(to, !short.is_empty())?;
        if !short.is_empty() {
            self.read(&t);
        }

        self.value(v)?;
        if !short.is_empty() {
            let word = operation(short).ok_or_else(|| anyhow!("{op} is not an AS3 operator"))?;
            self.emit(word, -1);
        }

        self.write(t, keep);

        Ok(())
    }

    fn keep_var(&mut self, v: &Var, keep: bool) -> Result<()> {
        if keep {
            self.coerce("", &v.kind)?;
            self.emit("dup", 1);
        }

        self.store_var(v);

        Ok(())
    }

    fn target(&mut self, to: &Expr, both: bool) -> Result<Target> {
        let t = match to {
            Expr::Name(n) if n == "this" => bail!("this can't be assigned to"),
            Expr::Name(n) => {
                let (i, _) = self.names.lexical(n);
                self.emit(format!("{} #{i}", match both {
                    true => "findpropstrict",
                    false => "findproperty",
                }), 1);

                Target::Field(i, self.sets_const(n))
            }
            Expr::Member(obj, n) if is_super(obj) => {
                self.emit("getlocal0", 1);

                Target::Super(self.names.field(n, true))
            }
            Expr::Member(obj, n) => {
                self.value(obj)?;
                let mine = self.on_this(obj);
                match slot_of(n) {
                    Some(s) => Target::Slot(s),
                    None => Target::Field(self.names.field(n, mine), mine && self.sets_const(n)),
                }
            }
            Expr::Index(obj, key) => {
                self.value(obj)?;
                if !both {
                    self.value(key)?;

                    return Ok(Target::Late(self.names.late(), None));
                }

                let (a, b) = (self.temp(), self.temp());
                self.set(a);
                self.value(key)?;
                self.set(b);
                self.get(a);
                self.get(b);

                return Ok(Target::Late(self.names.late(), Some((a, b))));
            }
            other => bail!("{} can't be assigned to", super::print::text(other)),
        };
        if both {
            self.emit("dup", 1);
        }

        Ok(t)
    }

    fn sets_const(&self, n: &str) -> bool {
        self.job == Job::Setup && self.names.own.contains_key(n)
    }

    fn read(&mut self, t: &Target) {
        match t {
            Target::Field(i, _) => self.emit(format!("getproperty #{i}"), 0),
            Target::Super(i) => self.emit(format!("getsuper #{i}"), 0),
            Target::Slot(s) => self.emit(format!("getslot {s}"), 0),
            Target::Late(i, held) => {
                if let Some((a, b)) = held {
                    self.get(*a);
                    self.get(*b);
                }

                self.emit(format!("getproperty #{i}"), -1);
            }
        }
    }

    fn write(&mut self, t: Target, keep: bool) {
        let held = keep.then(|| self.temp());
        if let Some(r) = held {
            self.emit("dup", 1);
            self.set(r);
        }

        match t {
            Target::Field(i, true) => self.emit(format!("initproperty #{i}"), -2),
            Target::Field(i, _) => self.emit(format!("setproperty #{i}"), -2),
            Target::Super(i) => self.emit(format!("setsuper #{i}"), -2),
            Target::Slot(s) => self.emit(format!("setslot {s}"), -2),
            Target::Late(i, regs) => {
                self.emit(format!("setproperty #{i}"), -3);
                if let Some((a, b)) = regs {
                    self.drop(b);
                    self.drop(a);
                }
            }
        }

        if let Some(r) = held {
            self.get(r);
            self.drop(r);
        }
    }

    fn bump(&mut self, a: &Expr, op: &str, keep: Option<bool>) -> Result<()> {
        let up = op == "++";
        if let Expr::Name(n) = a
            && let Some(v) = self.find(n)
        {
            let whole = v.kind == "int";
            if let (Place::Reg(r), true, None) = (&v.place, whole, keep) {
                self.emit(format!("{} {r}", pick(up, "inclocal_i", "declocal_i")), 0);

                return Ok(());
            }

            self.load_var(&v);
            if keep == Some(false) {
                self.numeric(&v.kind);
                self.emit("dup", 1);
            }

            self.emit(pick(up, "increment", "decrement"), 0);
            self.coerce("Number", &v.kind)?;
            if keep == Some(true) {
                self.emit("dup", 1);
            }

            self.store_var(&v);

            return Ok(());
        }

        if keep == Some(false) {
            return self.post(a, up);
        }

        let t = self.target(a, true)?;
        self.read(&t);
        self.emit(pick(up, "increment", "decrement"), 0);
        self.write(t, keep.is_some());

        Ok(())
    }

    fn post(&mut self, a: &Expr, up: bool) -> Result<()> {
        let t = self.target(a, false)?;
        let count = match t {
            Target::Late(..) => 2,
            _ => 1,
        };
        let regs: Vec<u32> = (0..count).map(|_| self.temp()).collect();
        for r in regs.iter().rev() {
            self.set(*r);
        }

        regs.iter().for_each(|r| self.get(*r));
        self.read(&t);
        self.numeric("*");
        self.emit("dup", 1);
        self.emit(pick(up, "increment", "decrement"), 0);
        let new = self.temp();
        self.set(new);
        regs.iter().for_each(|r| self.get(*r));
        self.get(new);
        self.write(t, false);
        self.drop(new);
        regs.iter().rev().for_each(|r| self.drop(*r));

        Ok(())
    }

    fn numeric(&mut self, kind: &str) {
        if !matches!(kind, "int" | "uint" | "Number") {
            self.emit("convert_d", 0);
        }
    }

    fn quiet(&mut self, e: &Expr) -> Result<()> {
        match e {
            Expr::Assign(op, to, v) => self.assign(op, to, v, false),
            Expr::Post(a, op) | Expr::Unary(op @ ("++" | "--"), a) => self.bump(a, op, None),
            Expr::Call(f, list) => self.call(f, list, false),
            Expr::Cond(test, yes, no) => {
                let (other, end) = (self.fresh(), self.fresh());
                self.test(test, false, &other)?;
                self.quiet(yes)?;
                self.emit(format!("jump {end}"), 0);
                self.mark(&other);
                self.quiet(no)?;
                self.mark(&end);

                Ok(())
            }
            Expr::Binary(op @ ("&&" | "||"), a, b) => {
                let end = self.fresh();
                self.test(a, *op == "||", &end)?;
                self.quiet(b)?;
                self.mark(&end);

                Ok(())
            }
            other => {
                self.value(other)?;
                self.emit("pop", -1);

                Ok(())
            }
        }
    }

    fn truth(&mut self, e: &Expr) -> Result<()> {
        let (op, a, b) = match e {
            Expr::Binary(op @ ("&&" | "||"), a, b) => (op, a, b),
            _ => {
                self.value(e)?;
                if self.kind(e) != "Boolean" {
                    self.emit("convert_b", 0);
                }

                return Ok(());
            }
        };
        let end = self.fresh();
        self.truth(a)?;
        self.emit("dup", 1);
        self.emit(format!("{} {end}", pick(*op == "&&", "iffalse", "iftrue")), -1);
        self.emit("pop", -1);
        self.truth(b)?;
        self.mark(&end);

        Ok(())
    }

    fn test(&mut self, e: &Expr, want: bool, to: &str) -> Result<()> {
        match e {
            Expr::Unary("!", a) => return self.test(a, !want, to),
            Expr::Lit(s) if s == "true" || s == "false" => {
                if (s == "true") == want {
                    self.emit(format!("jump {to}"), 0);
                }

                return Ok(());
            }
            Expr::Binary("&&" | "||", ..) => {
                self.truth(e)?;
                self.emit(format!("{} {to}", pick(want, "iftrue", "iffalse")), -1);

                return Ok(());
            }
            Expr::Binary(op, a, b) => {
                if let Some(word) = compare(op, want) {
                    self.value(a)?;
                    self.value(b)?;
                    self.emit(format!("{word} {to}"), -2);

                    return Ok(());
                }
            }
            _ => {}
        }

        self.value(e)?;
        self.emit(format!("{} {to}", pick(want, "iftrue", "iffalse")), -1);

        Ok(())
    }

    fn block(&mut self, body: &[Stmt]) -> Result<()> {
        for s in body {
            self.stmt(s)?;
        }

        Ok(())
    }

    fn leave(&mut self, e: Exit) {
        let kept = self.live.clone();
        self.depart(e);
        self.live = kept;
    }

    fn depart(&mut self, e: Exit) {
        let floor = match &e {
            Exit::Return(_) => 0,
            Exit::Jump { frames, .. } => *frames,
        };
        let fin = (floor..self.frames.len()).rev().find(|i| self.frames[*i].fin.is_some());
        if let Some(i) = fin {
            self.unscope(self.frames[i].scopes);
            self.kill_to(self.frames[i].temps);
            let f = &mut self.frames[i];
            f.exits.push(e);
            let (n, to) = (f.exits.len(), f.fin.clone().unwrap_or_default());
            self.number(n as i64);
            self.emit(format!("jump {to}"), -1);

            return;
        }

        match e {
            Exit::Return(None) => self.emit("returnvoid", 0),
            Exit::Return(Some(r)) => {
                self.get(r);
                self.emit("returnvalue", -1);
            }
            Exit::Jump { to, scopes, temps, .. } => {
                self.unscope(scopes);
                self.kill_to(temps);
                self.emit(format!("jump {to}"), 0);
            }
        }
    }

    fn hop(&mut self, label: &Label, again: bool) -> Result<()> {
        let fits = |f: &&Frame| match label {
            Some(_) => f.label == *label && (!again || f.cont.is_some()),
            None => !f.quiet && f.fin.is_none() && (!again || f.cont.is_some()),
        };
        let at = self.frames.iter().rev().position(|f| fits(&f)).map(|i| self.frames.len() - 1 - i).ok_or_else(|| anyhow!("{} outside a loop", pick(again, "continue", "break")))?;
        let f = &self.frames[at];
        let to = match again {
            true => f.cont.clone(),
            false => f.brk.clone(),
        };
        let exit = Exit::Jump { to: to.unwrap_or_default(), frames: at + 1, scopes: f.scopes, temps: f.temps };
        self.leave(exit);

        Ok(())
    }

    fn enter(&mut self, label: Label, brk: &str, cont: Option<&str>) {
        self.frames.push(Frame { label, brk: Some(brk.into()), cont: cont.map(str::to_string), quiet: false, fin: None, exits: Vec::new(), scopes: self.scopes.len(), temps: self.live.len() });
    }

    fn round(&mut self, label: Label, test: &Expr, steps: &[Expr], body: &[Stmt], first: bool) -> Result<()> {
        let (top, cont, check, end) = (self.fresh(), self.fresh(), self.fresh(), self.fresh());
        let endless = matches!(test, Expr::Lit(s) if s == "true");
        if first && !endless {
            self.emit(format!("jump {check}"), 0);
        }

        self.land(&top);
        self.enter(label, &end, Some(&cont));
        self.block(body)?;
        self.frames.pop();
        self.mark(&cont);
        for s in steps {
            self.quiet(s)?;
        }

        self.mark(&check);
        self.test(test, true, &top)?;
        self.mark(&end);

        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> Result<()> {
        match s {
            Stmt::Expr(e) => self.quiet(e),
            Stmt::Var(n, _, Some(v)) => self.assign("=", &name(n.clone()), v, false),
            Stmt::Var(..) | Stmt::Comment(_) | Stmt::Func(_) => Ok(()),
            Stmt::If(test, yes, no) => {
                let (other, end) = (self.fresh(), self.fresh());
                self.test(test, false, &other)?;
                self.block(yes)?;
                if !no.is_empty() && !super::ast::ends(yes) {
                    self.emit(format!("jump {end}"), 0);
                }

                self.mark(&other);
                self.block(no)?;
                self.mark(&end);

                Ok(())
            }
            Stmt::While(label, test, body) => self.round(*label, test, &[], body, true),
            Stmt::DoWhile(label, test, body) => self.round(*label, test, &[], body, false),
            Stmt::For(label, init, test, steps, body) => {
                self.block(init)?;

                self.round(*label, test, steps, body, true)
            }
            Stmt::ForIn { label, each, key, obj, body, .. } => self.for_in(*label, *each, key, obj, body),
            Stmt::Switch(label, subject, cases) => self.switch(*label, subject, cases),
            Stmt::Try(body, catches, last) => self.tries(body, catches, last.as_deref()),
            Stmt::With(e, body) => {
                let r = self.temp();
                self.value(e)?;
                self.emit("dup", 1);
                self.set(r);
                self.emit("pushwith", -1);
                self.scope(Scope::With(r));
                self.block(body)?;
                self.scopes.pop();
                self.emit("popscope", 0);
                self.drop(r);

                Ok(())
            }
            Stmt::Return(None) => {
                self.leave(Exit::Return(None));

                Ok(())
            }
            Stmt::Return(Some(e)) => {
                self.value(e)?;
                let direct = self.frames.iter().all(|f| f.fin.is_none());
                if direct {
                    self.emit("returnvalue", -1);

                    return Ok(());
                }

                self.next += 1;
                let r = self.next - 1;
                self.emit("coerce_a", 0);
                self.set(r);
                self.leave(Exit::Return(Some(r)));

                Ok(())
            }
            Stmt::Throw(e) => {
                self.value(e)?;
                self.emit("throw", -1);

                Ok(())
            }
            Stmt::Break(l) => self.hop(l, false),
            Stmt::Continue(l) => self.hop(l, true),
            Stmt::Labeled(n, body) => {
                let end = self.fresh();
                self.enter(Some(*n), &end, None);
                if let Some(f) = self.frames.last_mut() {
                    f.quiet = true;
                }

                self.block(body)?;
                self.frames.pop();
                self.mark(&end);

                Ok(())
            }
        }
    }

    fn for_in(&mut self, label: Label, each: bool, key: &Expr, obj: &Expr, body: &[Stmt]) -> Result<()> {
        let (o, i) = (self.temp(), self.temp());
        let (top, check, end) = (self.fresh(), self.fresh(), self.fresh());
        self.number(0);
        self.set(i);
        self.value(obj)?;
        self.emit("coerce_a", 0);
        self.set(o);
        self.emit(format!("jump {check}"), 0);
        self.land(&top);
        let word = pick(each, "nextvalue", "nextname");
        let local = match key {
            Expr::Name(n) => self.find(n),
            _ => None,
        };
        match local {
            Some(v) => {
                self.get(o);
                self.get(i);
                self.emit(word, -1);
                self.coerce("", &v.kind)?;
                self.store_var(&v);
            }
            None => {
                let t = self.target(key, false)?;
                self.get(o);
                self.get(i);
                self.emit(word, -1);
                self.write(t, false);
            }
        }

        self.enter(label, &end, Some(&check));
        self.block(body)?;
        self.frames.pop();
        self.mark(&check);
        self.emit(format!("hasnext2 {o}, {i}"), 1);
        self.emit(format!("iftrue {top}"), -1);
        self.mark(&end);
        self.drop(o);
        self.drop(i);

        Ok(())
    }

    fn filter(&mut self, obj: &Expr, test: &Expr) -> Result<()> {
        let (o, i, item, list) = (self.temp(), self.temp(), self.temp(), self.temp());
        let (top, check, skip) = (self.fresh(), self.fresh(), self.fresh());
        self.number(0);
        self.set(i);
        self.value(obj)?;
        self.emit("checkfilter", 0);
        self.emit("coerce_a", 0);
        self.set(o);
        let kind = self.names.packed("", "XMLList");
        self.emit(format!("getlex #{kind}"), 1);
        self.emit("pushstring \"\"", 1);
        self.emit("construct 1", -1);
        self.set(list);
        self.emit(format!("jump {check}"), 0);
        self.land(&top);
        self.get(o);
        self.get(i);
        self.emit("nextvalue", -1);
        self.emit("coerce_a", 0);
        self.emit("dup", 1);
        self.set(item);
        self.emit("pushwith", -1);
        self.scope(Scope::With(item));
        self.test(test, false, &skip)?;
        self.get(list);
        self.get(i);
        self.get(item);
        let late = self.names.late();
        self.emit(format!("setproperty #{late}"), -3);
        self.mark(&skip);
        self.scopes.pop();
        self.emit("popscope", 0);
        self.drop(item);
        self.mark(&check);
        self.emit(format!("hasnext2 {o}, {i}"), 1);
        self.emit(format!("iftrue {top}"), -1);
        self.drop(o);
        self.drop(i);
        self.get(list);
        self.drop(list);

        Ok(())
    }

    fn switch(&mut self, label: Label, subject: &Expr, cases: &[Case]) -> Result<()> {
        let r = self.temp();
        let (pick_at, end) = (self.fresh(), self.fresh());
        self.emit(format!("jump {pick_at}"), 0);
        self.enter(label, &end, None);
        let spots: Vec<String> = cases.iter().map(|_| self.fresh()).collect();
        for (c, l) in cases.iter().zip(&spots) {
            self.land(l);
            self.block(&c.body)?;
        }

        self.frames.pop();
        self.emit(format!("jump {end}"), 0);
        self.mark(&pick_at);
        self.value(subject)?;
        self.set(r);
        let join = self.fresh();
        let mut targets = Vec::new();
        let mut rest = end.clone();
        for (c, l) in cases.iter().zip(&spots) {
            for t in &c.tests {
                let test = match t {
                    Some(t) => t,
                    None => {
                        rest = l.clone();
                        continue;
                    }
                };
                let next = self.fresh();
                self.value(test)?;
                self.get(r);
                self.emit(format!("ifstrictne {next}"), -2);
                self.number(targets.len() as i64);
                self.emit(format!("jump {join}"), -1);
                self.mark(&next);
                targets.push(l.clone());
            }
        }

        self.number(targets.len() as i64);
        targets.push(rest.clone());
        self.mark(&join);
        self.drop(r);
        self.emit(format!("lookupswitch {rest}, [{}]", targets.join(", ")), -1);
        self.mark(&end);

        Ok(())
    }

    fn tries(&mut self, body: &[Stmt], catches: &[Catch], last: Option<&[Stmt]>) -> Result<()> {
        if let Some(last) = last {
            return self.finally(body, catches, last);
        }

        let (from, to, end) = (self.fresh(), self.fresh(), self.fresh());
        self.mark(&from);
        self.block(body)?;
        self.mark(&to);
        self.emit(format!("jump {end}"), 0);
        for c in catches {
            let at = self.fresh();
            let kind = match c.kind.as_deref() {
                None | Some("*") => "*".to_string(),
                Some(k) => format!("#{}", self.names.kind(k)?),
            };
            let space = self.names.space(Namespace::Package, "");
            let var = self.names.qname(space, &c.name);
            let idx = self.tries.len();
            self.tries.push(format!(".try {from} {to} {at} type {kind} name #{var}"));
            self.mark(&at);
            self.depth = 1;
            self.peak = self.peak.max(1);
            self.rescope();
            let r = self.temp();
            self.emit(format!("newcatch {idx}"), 1);
            self.emit("dup", 1);
            self.set(r);
            self.emit("dup", 1);
            self.emit("pushscope", -1);
            self.emit("swap", 0);
            self.emit("setslot 1", -2);
            self.vars.push(Var { name: c.name.clone(), place: Place::Slot(self.scopes.len(), 1), kind: c.kind.clone().unwrap_or_else(|| "*".into()) });
            self.scope(Scope::Held(r));
            self.block(&c.body)?;
            self.scopes.pop();
            self.vars.pop();
            self.emit("popscope", 0);
            self.drop(r);
            self.emit(format!("jump {end}"), 0);
        }

        self.mark(&end);

        Ok(())
    }

    fn finally(&mut self, body: &[Stmt], catches: &[Catch], last: &[Stmt]) -> Result<()> {
        let (from, to, at, fin, end) = (self.fresh(), self.fresh(), self.fresh(), self.fresh(), self.fresh());
        let (held, state) = (self.temp(), self.temp());
        self.frames.push(Frame { label: None, brk: None, cont: None, quiet: true, fin: Some(fin.clone()), exits: Vec::new(), scopes: self.scopes.len(), temps: self.live.len() });
        self.mark(&from);
        match catches.is_empty() {
            true => self.block(body)?,
            false => self.tries(body, catches, None)?,
        }

        let exits = self.frames.pop().map(|f| f.exits).unwrap_or_default();
        self.number(-1);
        self.emit(format!("jump {fin}"), -1);
        self.mark(&to);
        self.tries.push(format!(".try {from} {to} {at} type * name *"));
        self.mark(&at);
        self.depth = 1;
        self.rescope();
        self.emit("coerce_a", 0);
        self.set(held);
        self.number(0);
        self.land(&fin);
        self.set(state);
        self.block(last)?;
        self.get(state);
        self.drop(state);
        let spots: Vec<String> = (0..=exits.len()).map(|_| self.fresh()).collect();
        self.emit(format!("lookupswitch {end}, [{}]", spots.join(", ")), -1);
        self.mark(&spots[0]);
        self.get(held);
        self.emit("throw", -1);
        for (e, l) in exits.into_iter().zip(&spots[1..]) {
            self.mark(l);
            self.leave(e);
        }

        self.mark(&end);
        self.drop(held);

        Ok(())
    }

    fn function(&mut self, f: &Function) -> Result<()> {
        let mut outer: HashMap<String, String> = HashMap::new();
        for v in &self.vars {
            if !matches!(v.place, Place::Reg(_)) {
                outer.insert(v.name.clone(), v.kind.clone());
            }
        }

        let m = new_method(self.names);
        build(self.names, f, m, Spec { outer, scope: self.base_scope + self.scopes.len() as u32, ..Default::default() })?;
        self.emit(format!("newfunction {}", m.as_u30()), 1);

        Ok(())
    }

    fn hoist(&mut self, f: &Function) -> Result<()> {
        let mut list = Vec::new();
        for s in &f.body {
            if let Stmt::Func(inner) = s {
                list.push(inner.clone());
            }
        }

        for inner in list {
            self.function(&inner)?;
            if let Some(v) = self.find(&inner.name) {
                self.store_var(&v);
            }
        }

        Ok(())
    }
}

enum Target {
    Field(u32, bool),
    Super(u32),
    Slot(u32),
    Late(u32, Option<(u32, u32)>),
}

fn pick<T>(on: bool, yes: T, no: T) -> T {
    match on {
        true => yes,
        false => no,
    }
}

fn leak(op: &str) -> &'static str {
    ["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", ">>>"].into_iter().find(|o| *o == op).unwrap_or("+")
}

pub fn new_method(names: &mut Names) -> Index<Method> {
    let m = Index::new(names.file.methods.len() as u32);
    let body = Index::new(names.file.method_bodies.len() as u32);
    names.file.methods.push(Method { name: Index::new(0), params: Vec::new(), return_type: Index::new(0), flags: MethodFlags::empty(), body: Some(body) });
    names.file.method_bodies.push(MethodBody { method: m, max_stack: 0, num_locals: 0, init_scope_depth: 0, max_scope_depth: 0, code: Vec::new(), exceptions: Vec::new(), traits: Vec::new() });

    m
}

pub fn signature(names: &mut Names, f: &Function, m: Index<Method>, ctor: bool) -> Result<()> {
    let old = names.file.methods[m.as_u30() as usize].clone();
    let named = old.flags.contains(MethodFlags::HAS_PARAM_NAMES);
    let mut params = Vec::new();
    for p in f.params.iter().filter(|p| !p.rest) {
        let kind = Index::new(names.kind(p.kind.as_deref().unwrap_or("*"))?);
        let default_value = match &p.default {
            Some(d) => Some(names.constant(d).ok_or_else(|| anyhow!("the default of {} has to be a plain value", p.name))?),
            None => None,
        };
        let name = named.then(|| names.text(&p.name));
        params.push(MethodParam { name, kind, default_value });
    }

    let ret = match (&f.ret, ctor) {
        (_, true) => old.return_type,
        (Some(r), _) => Index::new(names.kind(r)?),
        (None, _) => Index::new(0),
    };
    let target = &mut names.file.methods[m.as_u30() as usize];
    target.flags.set(MethodFlags::HAS_OPTIONAL, params.iter().any(|p| p.default_value.is_some()));
    target.flags.set(MethodFlags::NEED_REST, f.params.iter().any(|p| p.rest));
    target.params = params;
    target.return_type = ret;

    Ok(())
}

fn generated(n: &str) -> bool {
    ["_loc", "param"].iter().any(|p| n.strip_prefix(p).is_some_and(|r| r.trim_end_matches('_').parse::<u32>().is_ok())) || matches!(n, "rest" | "arguments")
}

fn numbered(n: &str) -> Option<u32> {
    n.strip_prefix("_loc")?.strip_suffix('_')?.parse().ok().filter(|r| *r < 1000)
}

fn default_of(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "*" => return None,
        "int" | "uint" => "pushbyte 0",
        "Number" => "pushnan",
        "Boolean" => "pushfalse",
        _ => "pushnull",
    })
}

pub fn build(names: &mut Names, f: &Function, m: Index<Method>, spec: Spec) -> Result<()> {
    signature(names, f, m, spec.ctor)?;
    let mut body = f.body.clone();
    let mut locals = Vec::new();
    declared(&mut body, &mut locals);
    locals.retain(|(n, _)| !f.params.iter().any(|p| p.name == *n));
    let mut used = BTreeSet::new();
    names_of(&mut body, &mut used);
    for n in used.iter().filter(|n| n.starts_with("_loc") && generated(n)) {
        let known = locals.iter().any(|(l, _)| l == n) || spec.outer.contains_key(n) || f.params.iter().any(|p| p.name == *n);
        if !known {
            locals.push((n.clone(), "*".into()));
        }
    }

    let rest = f.params.iter().any(|p| p.rest);
    let fixed = f.params.len() as u32;
    let mut caught = BTreeSet::new();
    inner_names(&mut body, &mut caught);
    let active = has_functions(&mut body);
    let base_scope = spec.scope;
    let mut g = Gen {
        names,
        out: Vec::new(),
        tries: Vec::new(),
        depth: 0,
        peak: 0,
        scopes: Vec::new(),
        widest: 0,
        vars: Vec::new(),
        next: fixed + 1,
        free: Vec::new(),
        live: Vec::new(),
        frames: Vec::new(),
        labels: 0,
        job: spec.job,
        base_scope,
        traits: Vec::new(),
        args: (!rest && !spec.outer.contains_key("arguments")).then_some(fixed + 1),
        used_args: false,
    };
    if used.contains("arguments") && g.args.is_some() {
        g.next += 1;
    }

    let lowest = g.next;
    g.next = locals.iter().filter_map(|(n, _)| numbered(n)).map(|r| r + 1).fold(g.next, u32::max);
    let space = g.names.space(Namespace::Package, "");
    for (n, kind) in &spec.outer {
        let i = g.names.qname(space, n);
        g.vars.push(Var { name: n.clone(), place: Place::Scoped(i), kind: kind.clone() });
    }

    g.emit("getlocal0", 1);
    g.emit("pushscope", -1);
    g.scope(Scope::This);
    if active {
        let r = g.next;
        g.next += 1;
        g.emit("newactivation", 1);
        g.emit("dup", 1);
        g.set(r);
        g.emit("pushscope", -1);
        g.scope(Scope::Held(r));
    }

    let all: Vec<(String, String, Option<u32>)> = f.params.iter().enumerate().map(|(i, p)| {
        let kind = match p.rest {
            true => "Array".to_string(),
            false => p.kind.clone().unwrap_or_else(|| "*".into()),
        };

        (p.name.clone(), kind, Some(i as u32 + 1))
    }).chain(locals.iter().map(|(n, k)| (n.clone(), k.clone(), None))).collect();
    for (n, kind, param) in all {
        let held = active && caught.contains(&n);
        let place = match (held, param) {
            (true, _) => {
                let id = g.traits.len() as u32 + 1;
                let type_name = Index::new(g.names.kind(&kind)?);
                let name = Index::new(g.names.qname(space, &n));
                g.traits.push(Trait { name, kind: TraitKind::Slot { slot_id: id, type_name, value: None }, metadata: Vec::new(), is_final: false, is_override: false });

                Place::Slot(1, id)
            }
            (_, Some(r)) => Place::Reg(r),
            _ => {
                let r = numbered(&n).filter(|r| *r >= lowest).unwrap_or_else(|| {
                    g.next += 1;

                    g.next - 1
                });

                Place::Reg(r)
            }
        };
        let reg = match place {
            Place::Reg(r) => Some(r),
            _ => param,
        };
        if let Some(r) = reg.filter(|_| !generated(&n)) {
            g.emit(format!("debug 1, {}, {}, 0", quote(&n), r - 1), 0);
        }

        let v = Var { name: n.clone(), place, kind };
        if let (true, Some(r)) = (held, param) {
            g.get(r);
            g.store_var(&v);
        }

        let reset = matches!(v.place, Place::Reg(_)) && param.is_none() && !early(&body, &n);
        if let Some(op) = default_of(&v.kind).filter(|_| reset) {
            g.emit(op, 1);
            let from = match v.kind.as_str() {
                "int" | "Boolean" | "Number" => v.kind.clone(),
                _ => String::new(),
            };
            g.coerce(&from, &v.kind)?;
            g.store_var(&v);
        }

        g.vars.push(v);
    }

    for (n, v) in &spec.inits {
        let to = name(n.clone());
        let kept = std::mem::replace(&mut g.job, Job::Setup);
        let target = match spec.ctor {
            true => super::ast::member(name("this"), n.clone()),
            false => to,
        };
        g.assign("=", &target, v, false)?;
        g.job = kept;
    }

    g.hoist(f)?;
    g.block(&body)?;
    let finished = matches!(body.last(), Some(Stmt::Return(_) | Stmt::Throw(_)));
    let tail = g.out.last().is_some_and(|l| l.ends_with(':'));
    if !finished || tail {
        g.emit("returnvoid", 0);
    }

    let text = format!(".maxstack {}\n.locals {}\n.initscope {base_scope}\n.maxscope {}\n{}\n{}\n", g.peak.max(1), g.next.max(1), base_scope + g.widest as u32, g.tries.join("\n"), g.out.join("\n"));
    let (traits, args) = (g.traits, g.used_args);
    let slot = names.file.methods[m.as_u30() as usize].body.ok_or_else(|| anyhow!("this method has no code"))?.as_u30() as usize;
    names.file.method_bodies[slot].traits = traits;
    assemble(&mut names.file, m, &text)?;
    let flags = &mut names.file.methods[m.as_u30() as usize].flags;
    flags.set(MethodFlags::NEED_ARGUMENTS, args);
    flags.set(MethodFlags::NEED_ACTIVATION, active);

    Ok(())
}
