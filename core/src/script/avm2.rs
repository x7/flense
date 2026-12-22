use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use swf::avm2::types::{AbcFile, DefaultValue, Index, Method, MethodBody, MethodFlags, Multiname, Namespace, Op, Trait, TraitKind};
use swf::extensions::ReadSwfExt;

use super::ast::{Expr, Function, Param, Stmt, assign, binary, call, lit, member, name, unary, undup};
use super::flow::{Block, Graph, Handler, Term};
use super::print::{is_ident, number};
use super::tidy;

pub struct Abc {
    pub file: Arc<AbcFile>,
    pub imports: RefCell<BTreeSet<String>>,
    ids: Cell<u32>,
}

pub struct Step {
    pub at: usize,
    pub next: usize,
    pub op: Op,
}

struct Frame<'a> {
    body: &'a MethodBody,
    names: HashMap<u32, String>,
    kinds: RefCell<HashMap<String, String>>,
    temps: HashSet<usize>,
    alias: RefCell<HashMap<u32, Expr>>,
    scopes: RefCell<HashMap<u32, Expr>>,
    withs: RefCell<Vec<bool>>,
    catches: HashMap<usize, u32>,
}

fn find_catches(body: &MethodBody, code: &BTreeMap<usize, Step>) -> HashMap<usize, u32> {
    let mut held: HashMap<u32, Option<u32>> = HashMap::new();
    let mut last = None;
    let mut pushed = HashMap::new();
    for s in code.values() {
        match &s.op {
            Op::NewCatch { index } => last = Some(index.as_u30()),
            Op::SetLocal { index } => drop(held.insert(*index, last)),
            Op::GetLocal { index } => last = held.get(index).copied().flatten(),
            Op::PushScope | Op::PushWith => drop(pushed.insert(s.at, last)),
            Op::Dup | Op::Swap => {}
            _ => last = None,
        }
    }

    let mut out = HashMap::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut todo: Vec<(usize, Vec<Option<u32>>)> = std::iter::once(0).chain(body.exceptions.iter().map(|e| e.target_offset as usize)).map(|a| (a, Vec::new())).collect();
    while let Some((mut at, mut stack)) = todo.pop() {
        while let Some(s) = code.get(&at).filter(|_| seen.insert(at)) {
            match &s.op {
                Op::PushScope | Op::PushWith => stack.push(pushed.get(&at).copied().flatten()),
                Op::PopScope => drop(stack.pop()),
                Op::GetScopeObject { index } => {
                    if let Some(Some(c)) = stack.get(*index as usize) {
                        out.insert(at, *c);
                    }
                }
                _ => {}
            }

            todo.extend(jumps(s).into_iter().map(|t| (t, stack.clone())));
            if matches!(s.op, Op::Jump { .. } | Op::ReturnValue | Op::ReturnVoid | Op::Throw | Op::LookupSwitch(_)) {
                break;
            }

            at = s.next;
        }
    }

    out
}

pub fn steps(body: &MethodBody) -> BTreeMap<usize, Step> {
    let code = body.code.as_slice();
    let mut out: BTreeMap<usize, Step> = BTreeMap::new();
    let mut todo: Vec<usize> = std::iter::once(0).chain(body.exceptions.iter().map(|e| e.target_offset as usize)).collect();
    while let Some(mut at) = todo.pop() {
        while at < code.len() && !out.contains_key(&at) {
            let mut r = swf::avm2::read::Reader::new(&code[at..]);
            let op = match r.read_op() {
                Ok(op) => op,
                Err(_) => break,
            };
            let next = code.len() - r.as_slice().len();
            let step = Step { at, next, op };
            todo.extend(jumps(&step).into_iter().filter(|t| *t < code.len()));
            let stop = matches!(step.op, Op::Jump { .. } | Op::ReturnValue | Op::ReturnVoid | Op::Throw | Op::LookupSwitch(_));
            out.insert(at, step);
            if stop {
                break;
            }

            at = next;
        }
    }

    out
}

pub fn jumps(s: &Step) -> Vec<usize> {
    let rel = |o: i32| s.next.wrapping_add_signed(o as isize);
    match &s.op {
        Op::Jump { offset } => vec![rel(*offset)],
        Op::LookupSwitch(l) => std::iter::once(&l.default_offset).chain(l.case_offsets.iter()).map(|o| s.at.wrapping_add_signed(*o as isize)).collect(),
        op => compare(op).map(|(_, _, o)| vec![rel(o)]).unwrap_or_default(),
    }
}

fn compare(op: &Op) -> Option<(&'static str, bool, i32)> {
    let out = match op {
        Op::IfEq { offset } => ("==", true, *offset),
        Op::IfNe { offset } => ("!=", true, *offset),
        Op::IfStrictEq { offset } => ("===", true, *offset),
        Op::IfStrictNe { offset } => ("!==", true, *offset),
        Op::IfLt { offset } => ("<", true, *offset),
        Op::IfLe { offset } => ("<=", true, *offset),
        Op::IfGt { offset } => (">", true, *offset),
        Op::IfGe { offset } => (">=", true, *offset),
        Op::IfNlt { offset } => ("<", false, *offset),
        Op::IfNle { offset } => ("<=", false, *offset),
        Op::IfNgt { offset } => (">", false, *offset),
        Op::IfNge { offset } => (">=", false, *offset),
        Op::IfTrue { offset } => ("", true, *offset),
        Op::IfFalse { offset } => ("", false, *offset),
        _ => return None,
    };

    Some(out)
}

fn take(b: &mut Block) -> Expr {
    undup(b.pop())
}

fn args(b: &mut Block, n: u32) -> Vec<Expr> {
    let mut out: Vec<Expr> = (0..n).map(|_| take(b)).collect();
    out.reverse();

    out
}

fn push_binary(b: &mut Block, op: &'static str) {
    let r = take(b);
    let l = take(b);
    b.out.push(binary(op, l, r));
}

fn push_unary(b: &mut Block, op: &'static str) {
    let e = take(b);
    b.out.push(unary(op, e));
}

// add joins strings, so `s = s + 1` must not come back as `s++`, which only counts. Its 1 stays text, which never folds into ++.
fn push_add(b: &mut Block) {
    push_binary(b, "+");
    if let Some(Expr::Binary(_, _, r)) = b.out.last_mut()
        && **r == Expr::Int(1)
    {
        **r = lit("1");
    }
}

fn nudge(b: &mut Block, op: &'static str) {
    let e = take(b);
    b.out.push(binary(op, e, Expr::Int(1)));
}

fn field(obj: Expr, key: Expr) -> Expr {
    match (obj, key) {
        (Expr::Scope(_), Expr::Str(s)) => name(s),
        (obj, Expr::Str(s)) => member(obj, s),
        (obj, key) => Expr::Index(Box::new(obj), Box::new(key)),
    }
}

fn store(b: &mut Block, target: Expr, raw: Expr) {
    let id = match &raw {
        Expr::Dup(id, _) => Some(*id),
        _ => None,
    };
    let value = undup(raw);
    if let Some(top) = b.out.last_mut() {
        let twin = id.is_some() && matches!(top, Expr::Dup(x, _) if Some(*x) == id);
        if twin {
            *top = assign(target, value);
            return;
        }

        if let Expr::Binary(op @ ("+" | "-"), l, r) = &value
            && **l == target
            && **r == Expr::Int(1)
            && undup(top.clone()) == target
        {
            let post = match *op {
                "+" => "++",
                _ => "--",
            };
            *top = Expr::Post(Box::new(target), post);
            return;
        }
    }

    b.stmts.push(Stmt::Expr(assign(target, value)));
}

fn kind_of(e: &Expr) -> Option<&'static str> {
    match e {
        Expr::Int(_) => Some("int"),
        Expr::Str(_) => Some("String"),
        Expr::Lit(s) if s == "true" || s == "false" => Some("Boolean"),
        Expr::Lit(s) if s.parse::<f64>().is_ok() || s == "NaN" => Some("Number"),
        Expr::Binary("==" | "!=" | "===" | "!==" | "<" | ">" | "<=" | ">=" | "in" | "is" | "instanceof", ..) | Expr::Unary("!", _) => Some("Boolean"),
        Expr::Binary("-" | "*" | "/" | "%", ..) => Some("Number"),
        Expr::Binary("&" | "|" | "^" | "<<" | ">>", ..) | Expr::Unary("~", _) => Some("int"),
        Expr::Array(_) => Some("Array"),
        Expr::Object(_) => Some("Object"),
        Expr::Func(_) => Some("Function"),
        Expr::Dup(_, a) => kind_of(a),
        Expr::New(_, _) => None,
        _ => None,
    }
}

impl Abc {
    pub fn parse(data: &[u8]) -> Result<Abc> {
        let file = swf::avm2::read::Reader::new(data).read().map_err(|e| anyhow!("bad ABC block: {e}"))?;

        Ok(Abc::of(Arc::new(file)))
    }

    pub fn of(file: Arc<AbcFile>) -> Abc {
        Abc { file, imports: RefCell::new(BTreeSet::new()), ids: Cell::new(0) }
    }

    pub fn string(&self, i: Index<String>) -> String {
        match i.as_u30() {
            0 => String::new(),
            n => self.file.constant_pool.strings.get(n as usize - 1).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default(),
        }
    }

    pub fn namespace(&self, i: Index<Namespace>) -> Option<&Namespace> {
        self.file.constant_pool.namespaces.get((i.as_u30() as usize).checked_sub(1)?)
    }

    pub fn package_of(&self, i: Index<Namespace>) -> String {
        match self.namespace(i) {
            Some(Namespace::Package(s) | Namespace::PackageInternal(s) | Namespace::Namespace(s)) => self.string(*s),
            _ => String::new(),
        }
    }

    pub fn multiname(&self, i: Index<Multiname>) -> Option<&Multiname> {
        self.file.constant_pool.multinames.get((i.as_u30() as usize).checked_sub(1)?)
    }

    fn name_or_any(&self, i: Index<String>) -> String {
        match i.as_u30() {
            0 => "*".into(),
            _ => self.string(i),
        }
    }

    pub fn local_name(&self, i: Index<Multiname>) -> String {
        match self.multiname(i) {
            None => "*".into(),
            Some(Multiname::QName { name, .. } | Multiname::RTQName { name } | Multiname::Multiname { name, .. }) => self.name_or_any(*name),
            Some(Multiname::QNameA { name, .. } | Multiname::RTQNameA { name } | Multiname::MultinameA { name, .. }) => format!("@{}", self.name_or_any(*name)),
            Some(Multiname::TypeName { base_type, parameters }) => {
                let list: Vec<String> = parameters.iter().map(|p| self.type_name(*p)).collect();

                format!("{}.<{}>", self.type_name(*base_type), list.join(", "))
            }
            Some(_) => "*".into(),
        }
    }

    pub fn full_name(&self, i: Index<Multiname>) -> String {
        let short = self.local_name(i);
        let pack = match self.multiname(i) {
            Some(Multiname::QName { namespace, .. }) => self.package_of(*namespace),
            _ => String::new(),
        };

        match pack.is_empty() {
            true => short,
            false => format!("{pack}.{short}"),
        }
    }

    pub fn type_name(&self, i: Index<Multiname>) -> String {
        if i.as_u30() == 0 {
            return "*".into();
        }

        self.note_import(i);

        self.local_name(i)
    }

    fn note_import(&self, i: Index<Multiname>) {
        if let Some(Multiname::QName { namespace, name }) = self.multiname(i) {
            let pack = self.package_of(*namespace);
            let short = self.string(*name);
            if !pack.is_empty() && !pack.contains([':', '/']) && is_ident(&short) {
                self.imports.borrow_mut().insert(format!("{pack}.{short}"));
            }
        }
    }

    pub fn default_value(&self, v: &DefaultValue) -> Expr {
        let pool = &self.file.constant_pool;
        let slot = |n: u32| (n as usize).wrapping_sub(1);
        match v {
            DefaultValue::Int(i) => Expr::Int(pool.ints.get(slot(i.as_u30())).copied().unwrap_or(0) as i64),
            DefaultValue::Uint(i) => Expr::Int(pool.uints.get(slot(i.as_u30())).copied().unwrap_or(0) as i64),
            DefaultValue::Double(i) => self.double(*i),
            DefaultValue::String(i) => Expr::Str(self.string(*i)),
            DefaultValue::True => lit("true"),
            DefaultValue::False => lit("false"),
            DefaultValue::Null => lit("null"),
            DefaultValue::Undefined => lit("undefined"),
            DefaultValue::Namespace(n) | DefaultValue::Package(n) | DefaultValue::PackageInternal(n) | DefaultValue::Protected(n) | DefaultValue::Explicit(n) | DefaultValue::StaticProtected(n) | DefaultValue::Private(n) => Expr::Str(self.package_of(*n)),
        }
    }

    fn double(&self, i: Index<f64>) -> Expr {
        let v = (i.as_u30() as usize).checked_sub(1).and_then(|n| self.file.constant_pool.doubles.get(n)).copied().unwrap_or(f64::NAN);
        match v.fract() == 0.0 && v.abs() < 1e15 {
            true => Expr::Int(v as i64),
            false => lit(number(v)),
        }
    }

    pub fn body_of(&self, m: Index<Method>) -> Option<&MethodBody> {
        let body = self.file.methods.get(m.as_u30() as usize)?.body?;

        self.file.method_bodies.get(body.as_u30() as usize)
    }

    pub fn function(&self, m: Index<Method>, fname: &str) -> Function {
        self.function_in(m, fname, "this")
    }

    pub fn function_in(&self, m: Index<Method>, fname: &str, this: &str) -> Function {
        let method = match self.file.methods.get(m.as_u30() as usize) {
            Some(m) => m,
            None => return Function { name: fname.to_string(), ..Default::default() },
        };
        let body = self.body_of(m);
        let mut names = self.register_names(method, body);
        names.insert(0, this.to_string());
        let mut params: Vec<Param> = method.params.iter().enumerate().map(|(i, p)| Param {
            name: names[&(i as u32 + 1)].clone(),
            kind: Some(self.type_name(p.kind)),
            default: p.default_value.as_ref().map(|d| self.default_value(d)),
            rest: false,
        }).collect();
        if method.flags.contains(MethodFlags::NEED_REST) {
            params.push(Param { name: names[&(params.len() as u32 + 1)].clone(), rest: true, ..Default::default() });
        }

        let code = body.map(|b| self.decompile(b, names)).unwrap_or_default();

        Function { name: fname.to_string(), params, ret: Some(self.type_name(method.return_type)), body: code }
    }

    fn register_names(&self, method: &Method, body: Option<&MethodBody>) -> HashMap<u32, String> {
        let mut names = HashMap::from([(0, "this".to_string())]);
        for (i, p) in method.params.iter().enumerate() {
            let given = p.name.map(|n| self.string(n)).filter(|n| is_ident(n));
            names.insert(i as u32 + 1, given.unwrap_or_else(|| format!("param{}", i + 1)));
        }

        let next = method.params.len() as u32 + 1;
        if method.flags.contains(MethodFlags::NEED_REST) {
            names.insert(next, "rest".into());
        }

        if method.flags.contains(MethodFlags::NEED_ARGUMENTS) {
            names.insert(next, "arguments".into());
        }

        for s in body.map(steps).unwrap_or_default().values() {
            if let Op::Debug { is_local_register: true, register_name, register, .. } = &s.op {
                let n = self.string(*register_name);
                if is_ident(&n) && !names.values().any(|v| *v == n) {
                    names.insert(*register as u32 + 1, n);
                }
            }
        }

        names
    }

    fn decompile(&self, body: &MethodBody, names: HashMap<u32, String>) -> Vec<Stmt> {
        let code = steps(body);
        if code.is_empty() {
            return vec![Stmt::Comment("method body could not be decoded".into())];
        }

        let mut leaders = BTreeSet::from([0]);
        for s in code.values() {
            let to = jumps(s);
            if !to.is_empty() || matches!(s.op, Op::ReturnValue | Op::ReturnVoid | Op::Throw) {
                leaders.insert(s.next);
            }

            leaders.extend(to);
        }

        for e in &body.exceptions {
            leaders.extend([e.from_offset as usize, e.to_offset as usize, e.target_offset as usize]);
        }

        leaders.retain(|l| code.contains_key(l));
        let starts: Vec<usize> = leaders.into_iter().collect();
        let frame = Frame {
            body,
            temps: find_temps(&code, &starts),
            names,
            kinds: Default::default(),
            alias: Default::default(),
            scopes: Default::default(),
            withs: Default::default(),
            catches: find_catches(body, &code),
        };
        let mut g = self.graph(&frame, &code, &starts);
        g.reduce();
        for b in &mut g.blocks {
            fix_lookup(b);
        }

        g.reduce();
        g.settle();
        g.reduce();
        let mut out = g.structure();
        clean(&mut out, &frame);
        tidy::tidy(&mut out);
        let params: Vec<&String> = frame.names.iter().filter(|(r, _)| **r == 0 || !self.is_plain_local(&frame, **r)).map(|(_, n)| n).collect();
        let locals: HashSet<String> = (0..body.num_locals).map(|r| frame.reg(r)).filter(|n| !params.contains(&n)).collect();
        let kinds = frame.kinds.borrow();
        self.declare_activation(&frame, &mut out);
        tidy::plain_returns(&mut out, &|n| n.starts_with("_loc") && locals.contains(n));
        tidy::declare_locals(&mut out, &|n| locals.contains(n), &|n| Some(kinds.get(n).cloned().unwrap_or_else(|| "*".into())));
        tidy::renumber(&mut out);

        out
    }

    fn is_plain_local(&self, frame: &Frame, r: u32) -> bool {
        let method = &self.file.methods[frame.body.method.as_u30() as usize];
        let extra = method.flags.intersects(MethodFlags::NEED_REST | MethodFlags::NEED_ARGUMENTS) as u32;

        r > method.params.len() as u32 + extra
    }

    fn declare_activation(&self, frame: &Frame, out: &mut Vec<Stmt>) {
        let params: Vec<&String> = frame.names.values().collect();
        for t in &frame.body.traits {
            let n = self.local_name(t.name);
            let mut seen = false;
            super::ast::walk_exprs(out, &mut |e| seen |= matches!(e, Expr::Name(x) if *x == n));
            if params.contains(&&n) {
                let echo = |s: &Stmt| matches!(s, Stmt::Expr(Expr::Assign("=", a, b)) if **a == name(n.clone()) && a == b);
                out.retain(|s| !echo(s));
                continue;
            }

            if seen {
                let kind = match &t.kind {
                    TraitKind::Slot { type_name, .. } | TraitKind::Const { type_name, .. } => self.type_name(*type_name),
                    _ => "*".into(),
                };
                tidy::declare_locals(out, &|x| x == n, &|_| Some(kind.clone()));
            }
        }
    }

    fn graph(&self, frame: &Frame, code: &BTreeMap<usize, Step>, starts: &[usize]) -> Graph {
        let exit = starts.len();
        let index: HashMap<usize, usize> = starts.iter().enumerate().map(|(i, s)| (*s, i)).collect();
        let at = |o: usize| index.get(&o).copied().unwrap_or(exit);
        let mut blocks = vec![Block::default(); exit + 1];
        for e in &frame.body.exceptions {
            let var = self.catch_name(e.variable_name);
            blocks[at(e.target_offset as usize)].out = vec![name(var)];
        }

        for (i, start) in starts.iter().enumerate() {
            let stop = starts.get(i + 1).copied().unwrap_or(usize::MAX);
            let b = &mut blocks[i];
            let mut last_end = exit;
            let mut hint = None;
            frame.alias.borrow_mut().clear();
            let mut range = code.range(*start..stop).map(|(_, s)| s).peekable();
            while let Some(s) = range.next() {
                last_end = at(s.next);
                b.term = Term::Goto(last_end);
                if let Some((op, sense, _)) = compare(&s.op) {
                    let to = at(jumps(s)[0]);
                    let test = match op {
                        "" => b.pop(),
                        op => {
                            let r = take(b);

                            binary(op, take(b), r)
                        }
                    };
                    b.term = match sense {
                        true => super::avm1::branch(test, to, last_end),
                        false => super::avm1::branch(test, last_end, to),
                    };
                    continue;
                }

                match &s.op {
                    Op::Jump { .. } => b.term = Term::Goto(at(jumps(s)[0])),
                    Op::ReturnVoid => b.term = Term::Return(None),
                    Op::ReturnValue => b.term = Term::Return(Some(take(b))),
                    Op::Throw => b.term = Term::Throw(take(b)),
                    Op::LookupSwitch(_) => {
                        let to = jumps(s);
                        let mut cases: Vec<(Vec<Option<Expr>>, usize)> = to[1..].iter().enumerate().map(|(n, t)| (vec![Some(Expr::Int(n as i64))], at(*t))).collect();
                        cases.push((vec![None], at(to[0])));
                        b.term = Term::Switch(take(b), cases);
                    }
                    op => hint = self.exec(b, frame, s.at, op, range.peek().map(|n| &n.op), hint.take()),
                }
            }

            if let Term::End = b.term {
                b.term = Term::Goto(last_end);
            }
        }

        let mut g = Graph::new(blocks);
        self.add_tries(&mut g, frame, starts, &at);

        g
    }

    fn catch_name(&self, i: Index<Multiname>) -> String {
        match i.as_u30() {
            0 => "_error_".into(),
            _ => self.local_name(i),
        }
    }

    fn add_tries(&self, g: &mut Graph, frame: &Frame, starts: &[usize], at: &dyn Fn(usize) -> usize) {
        let mut ranges: BTreeMap<(usize, usize), Vec<Handler>> = BTreeMap::new();
        for e in &frame.body.exceptions {
            let kind = match e.type_name.as_u30() {
                0 => "*".into(),
                _ => self.type_name(e.type_name),
            };
            let h = Handler { name: self.catch_name(e.variable_name), kind: Some(kind), target: at(e.target_offset as usize) };
            ranges.entry((e.from_offset as usize, e.to_offset as usize)).or_default().push(h);
        }

        let mut list: Vec<((usize, usize), Vec<Handler>)> = ranges.into_iter().filter(|((a, b), _)| a < b).collect();
        list.sort_by_key(|((a, b), _)| b - a);
        let mut place: Vec<usize> = starts.to_vec();
        place.resize(g.blocks.len(), usize::MAX);
        let mut heads: HashMap<usize, usize> = HashMap::new();
        for ((from, to), handlers) in list {
            let head = heads.get(&from).copied().unwrap_or_else(|| at(from));
            let node = g.blocks.len();
            let inside = |b: usize| (from..to).contains(&place[b]);
            let mut exits = BTreeSet::new();
            for b in 0..node {
                match inside(b) {
                    true => exits.extend(g.blocks[b].term.targets().into_iter().filter(|t| !inside(*t) && !handlers.iter().any(|h| h.target == *t))),
                    false => g.blocks[b].term.retarget(head, node),
                }
            }

            let exits: BTreeSet<usize> = exits.into_iter().map(|t| g.landing(t)).filter(|t| !inside(*t)).collect();
            let leads = exits.iter().copied().filter(|e| !matches!(g.blocks[*e].term, Term::Return(_) | Term::Throw(_)) || exits.len() == 1).collect::<Vec<_>>();
            if let [only] = leads.as_slice() {
                g.exits.push((node, *only));
                g.pinned.insert(*only);
            }

            g.pinned.insert(head);
            g.blocks.push(Block { term: Term::Try(head, handlers), ..Default::default() });
            g.pinned.insert(node);
            place.push(from);
            heads.insert(from, node);
        }

        if let Some(node) = heads.get(&0) {
            let first = std::mem::replace(&mut g.blocks[0], Block { term: Term::Goto(*node), ..Default::default() });
            let moved = g.blocks.len();
            g.blocks.push(first);
            g.blocks.iter_mut().skip(1).for_each(|b| b.term.retarget(0, moved));
            g.exits.iter_mut().filter(|(_, t)| *t == 0).for_each(|(_, t)| *t = moved);
            g.pinned.insert(moved);
        }
    }

    fn resolve(&self, b: &mut Block, i: Index<Multiname>) -> Expr {
        match self.multiname(i) {
            Some(Multiname::RTQName { .. } | Multiname::RTQNameA { .. }) => {
                let _ = take(b);

                Expr::Str(self.local_name(i))
            }
            Some(Multiname::RTQNameL | Multiname::RTQNameLA) => {
                let key = take(b);
                let _ = take(b);

                key
            }
            Some(Multiname::MultinameL { .. } | Multiname::MultinameLA { .. }) => return dynamic(take(b)),
            _ => Expr::Str(self.local_name(i)),
        }
    }

    fn catch_scope(&self, frame: &Frame, i: u32) -> Expr {
        let var = frame.body.exceptions.get(i as usize).map(|e| self.catch_name(e.variable_name)).unwrap_or_default();

        Expr::Scope(Box::new(name(format!("catch {var}"))))
    }

    fn slot_name(&self, traits: &[Trait], slot: u32) -> Option<String> {
        let by_id = traits.iter().find(|t| matches!(&t.kind, TraitKind::Slot { slot_id, .. } | TraitKind::Const { slot_id, .. } | TraitKind::Class { slot_id, .. } | TraitKind::Function { slot_id, .. } if *slot_id == slot));

        by_id.or_else(|| traits.get(slot as usize - 1)).map(|t| self.local_name(t.name))
    }

    fn slot(&self, frame: &Frame, obj: Expr, slot: u32) -> Expr {
        let found = match &obj {
            Expr::Scope(inner) => match &**inner {
                Expr::Name(n) if n.starts_with("catch ") => Some(n[6..].to_string()),
                _ => self.slot_name(&frame.body.traits, slot),
            },
            Expr::Entry(_) => self.slot_name(&frame.body.traits, slot),
            _ => None,
        };

        match found {
            Some(n) => name(n),
            None => member(obj, format!("slot{slot}")),
        }
    }

    fn exec(&self, b: &mut Block, frame: &Frame, at: usize, op: &Op, next: Option<&Op>, hint: Option<String>) -> Option<String> {
        let implicit = matches!(next, Some(Op::SetLocal { .. } | Op::SetProperty { .. } | Op::InitProperty { .. } | Op::SetSlot { .. } | Op::ReturnValue | Op::Dup | Op::Increment | Op::Decrement));
        match op {
            Op::ConvertI | Op::CoerceI => return cast(b, "int", implicit),
            Op::ConvertU | Op::CoerceU => return cast(b, "uint", implicit),
            Op::ConvertD | Op::CoerceD => return cast(b, "Number", implicit),
            Op::ConvertS => return cast(b, "String", implicit),
            Op::CoerceS => return Some("String".into()),
            Op::ConvertB | Op::CoerceB => return Some("Boolean".into()),
            Op::CoerceA => return Some("*".into()),
            Op::ConvertO | Op::CoerceO => return Some("Object".into()),
            Op::Coerce { index } => return Some(self.type_name(*index)),
            Op::SetLocal { index } => self.set_local(b, frame, at, *index, hint),
            Op::GetLocal { index } if matches!(next, Some(Op::Kill { index: k }) if k == index) && self.reuse(b, frame, *index) => {}
            Op::GetLocal { index } => {
                let held = frame.scopes.borrow().get(index).cloned().or_else(|| frame.alias.borrow().get(index).cloned());
                b.out.push(held.unwrap_or_else(|| name(frame.reg(*index))));
            }
            Op::Kill { index } => {
                frame.alias.borrow_mut().remove(index);
                if self.is_plain_local(frame, *index) {
                    frame.scopes.borrow_mut().remove(index);
                }
            }
            Op::IncLocal { index } | Op::IncLocalI { index } => {
                let target = name(frame.reg(*index));
                store(b, target.clone(), binary("+", target, Expr::Int(1)));
            }
            Op::DecLocal { index } | Op::DecLocalI { index } => {
                let target = name(frame.reg(*index));
                store(b, target.clone(), binary("-", target, Expr::Int(1)));
            }
            Op::Dup => {
                let e = undup(b.pop());
                self.ids.set(self.ids.get() + 1);
                let copy = match e {
                    Expr::Scope(_) => e,
                    _ => Expr::Dup(self.ids.get(), Box::new(e)),
                };
                b.out.push(copy.clone());
                b.out.push(copy);
            }
            Op::Swap => {
                let x = b.pop();
                let y = b.pop();
                b.out.push(x);
                b.out.push(y);
            }
            Op::Pop => {
                let e = b.pop();
                if !e.silent_pop() {
                    b.stmts.push(Stmt::Expr(e));
                }
            }
            Op::PushScope => {
                let _ = b.pop();
                frame.withs.borrow_mut().push(false);
            }
            Op::PushWith => {
                let e = take(b);
                b.stmts.push(Stmt::Expr(call(name("@with"), vec![e])));
                frame.withs.borrow_mut().push(true);
            }
            Op::PopScope => {
                if frame.withs.borrow_mut().pop() == Some(true) {
                    b.stmts.push(Stmt::Expr(call(name("@with"), vec![])));
                }
            }
            Op::NewActivation => b.out.push(Expr::Scope(Box::new(name("activation")))),
            Op::NewCatch { index } => b.out.push(self.catch_scope(frame, index.as_u30())),
            Op::GetGlobalScope => b.out.push(Expr::Scope(Box::new(name("global")))),
            Op::GetScopeObject { .. } if frame.catches.contains_key(&at) => b.out.push(self.catch_scope(frame, frame.catches[&at])),
            Op::GetScopeObject { .. } | Op::GetOuterScope { .. } => b.out.push(Expr::Scope(Box::new(name("scope")))),
            Op::GetSlot { index } => {
                let obj = take(b);
                b.out.push(self.slot(frame, obj, *index));
            }
            Op::SetSlot { index } => {
                let v = b.pop();
                let obj = take(b);
                let target = self.slot(frame, obj, *index);
                if undup(v.clone()) != target {
                    store(b, target, v);
                }
            }
            Op::NewFunction { index } => b.out.push(Expr::Func(Box::new(self.function(*index, "")))),
            other => self.objects(b, other),
        }

        None
    }

    fn reuse(&self, b: &mut Block, frame: &Frame, r: u32) -> bool {
        let tmp = name(frame.reg(r));
        let held = frame.alias.borrow().get(&r).cloned().map(undup);
        let value = match b.stmts.last() {
            Some(Stmt::Expr(Expr::Assign("=", to, v))) if **to != tmp => match &**v {
                Expr::Assign("=", t, inner) if **t == tmp => (**inner).clone(),
                v if held.as_ref() == Some(v) && !matches!(v, Expr::Int(_) | Expr::Lit(_)) => v.clone(),
                _ => return false,
            },
            _ => return false,
        };
        if let Some(Stmt::Expr(Expr::Assign(_, to, _))) = b.stmts.pop() {
            b.out.push(assign(*to, value));
        }

        true
    }

    fn set_local(&self, b: &mut Block, frame: &Frame, at: usize, r: u32, hint: Option<String>) {
        let raw = b.pop();
        if matches!(undup(raw.clone()), Expr::Scope(_)) {
            frame.scopes.borrow_mut().insert(r, undup(raw));
            return;
        }

        frame.scopes.borrow_mut().remove(&r);
        if frame.temps.contains(&at) && undup(raw.clone()).is_pure() {
            frame.alias.borrow_mut().insert(r, raw);
            return;
        }

        let reg = frame.reg(r);
        let kind = hint.or_else(|| kind_of(&raw).map(str::to_string)).or_else(|| match &raw {
            Expr::New(c, _) => Some(super::print::text(c)),
            _ => None,
        });
        if let Some(k) = kind {
            let mut kinds = frame.kinds.borrow_mut();
            let old = kinds.get(&reg).cloned();
            let merged = match old.as_deref() {
                None => k,
                Some(o) if o == k => k,
                Some("int") if matches!(k.as_str(), "Number" | "uint") => k,
                Some("Number" | "uint") if k == "int" => old.unwrap_or_default(),
                _ => "*".into(),
            };
            kinds.insert(reg.clone(), merged);
        }

        store(b, name(reg), raw);
    }

    fn objects(&self, b: &mut Block, op: &Op) {
        match op {
            Op::FindProperty { index } | Op::FindPropStrict { index } => {
                let key = self.resolve(b, *index);
                self.note_import(*index);
                b.out.push(Expr::Scope(Box::new(key)));
            }
            Op::FindDef { index } | Op::GetLex { index } => {
                self.note_import(*index);
                b.out.push(name(self.local_name(*index)));
            }
            Op::GetProperty { index } => {
                let key = self.resolve(b, *index);
                let obj = take(b);
                b.out.push(field(obj, key));
            }
            Op::SetProperty { index } | Op::InitProperty { index } => {
                let v = b.pop();
                let key = self.resolve(b, *index);
                let obj = take(b);
                store(b, field(obj, key), v);
            }
            Op::DeleteProperty { index } => {
                let key = self.resolve(b, *index);
                let obj = take(b);
                b.out.push(unary("delete", field(obj, key)));
            }
            Op::GetSuper { index } => {
                let key = self.resolve(b, *index);
                let _ = b.pop();
                b.out.push(field(name("super"), key));
            }
            Op::SetSuper { index } => {
                let v = b.pop();
                let key = self.resolve(b, *index);
                let _ = b.pop();
                store(b, field(name("super"), key), v);
            }
            Op::GetDescendants { index } => {
                let key = self.resolve(b, *index);
                let obj = take(b);
                let tail = match key {
                    Expr::Str(s) => format!(".{s}"),
                    other => format!(".[{}]", super::print::text(&other)),
                };
                b.out.push(member(obj, tail));
            }
            Op::CallProperty { index, num_args } | Op::CallPropLex { index, num_args } => {
                let e = self.call_property(b, *index, *num_args);
                b.out.push(e);
            }
            Op::CallPropVoid { index, num_args } => {
                let e = self.call_property(b, *index, *num_args);
                b.stmts.push(Stmt::Expr(e));
            }
            Op::CallSuper { index, num_args } | Op::CallSuperVoid { index, num_args } => {
                let list = args(b, *num_args);
                let key = self.resolve(b, *index);
                let _ = b.pop();
                let e = call(field(name("super"), key), list);
                match op {
                    Op::CallSuper { .. } => b.out.push(e),
                    _ => b.stmts.push(Stmt::Expr(e)),
                }
            }
            Op::ConstructProp { index, num_args } => {
                let list = args(b, *num_args);
                let key = self.resolve(b, *index);
                let obj = take(b);
                b.out.push(Expr::New(Box::new(field(obj, key)), list));
            }
            Op::ConstructSuper { num_args } => {
                let list = args(b, *num_args);
                let _ = b.pop();
                b.stmts.push(Stmt::Expr(call(name("super"), list)));
            }
            Op::Construct { num_args } => {
                let list = args(b, *num_args);
                let obj = take(b);
                b.out.push(Expr::New(Box::new(obj), list));
            }
            Op::Call { num_args } => {
                let list = args(b, *num_args);
                let _ = b.pop();
                let f = take(b);
                b.out.push(call(f, list));
            }
            Op::CallMethod { index, num_args } => {
                let list = args(b, *num_args);
                let obj = take(b);
                b.out.push(call(member(obj, format!("method{index}")), list));
            }
            Op::CallStatic { index, num_args } => {
                let list = args(b, *num_args);
                let obj = take(b);
                b.out.push(call(member(obj, format!("method{}", index.as_u30())), list));
            }
            Op::ApplyType { num_types } => {
                let list = args(b, *num_types);
                let base = take(b);
                b.out.push(Expr::Generic(Box::new(base), list));
            }
            Op::NewClass { index } => {
                let _ = b.pop();
                let n = self.file.instances.get(index.as_u30() as usize).map(|i| self.local_name(i.name)).unwrap_or_default();
                b.out.push(name(n));
            }
            Op::NewArray { num_args } => {
                let list = args(b, *num_args);
                b.out.push(Expr::Array(list));
            }
            Op::NewObject { num_args } => {
                let list = args(b, num_args * 2);
                let pairs = list.chunks_exact(2).map(|c| (c[0].clone(), c[1].clone())).collect();
                b.out.push(Expr::Object(pairs));
            }
            Op::IsType { index } => {
                let l = take(b);
                b.out.push(binary("is", l, name(self.type_name(*index))));
            }
            Op::AsType { type_name } => {
                let l = take(b);
                b.out.push(binary("as", l, name(self.type_name(*type_name))));
            }
            other => self.simple(b, other),
        }
    }

    fn call_property(&self, b: &mut Block, i: Index<Multiname>, n: u32) -> Expr {
        let list = args(b, n);
        let key = self.resolve(b, i);
        let obj = take(b);

        call(field(obj, key), list)
    }

    fn simple(&self, b: &mut Block, op: &Op) {
        match op {
            Op::Add => push_add(b),
            Op::AddI => push_binary(b, "+"),
            Op::Subtract | Op::SubtractI => push_binary(b, "-"),
            Op::Multiply | Op::MultiplyI => push_binary(b, "*"),
            Op::Divide => push_binary(b, "/"),
            Op::Modulo => push_binary(b, "%"),
            Op::BitAnd => push_binary(b, "&"),
            Op::BitOr => push_binary(b, "|"),
            Op::BitXor => push_binary(b, "^"),
            Op::LShift => push_binary(b, "<<"),
            Op::RShift => push_binary(b, ">>"),
            Op::URShift => push_binary(b, ">>>"),
            Op::Equals => push_binary(b, "=="),
            Op::StrictEquals => push_binary(b, "==="),
            Op::LessThan => push_binary(b, "<"),
            Op::LessEquals => push_binary(b, "<="),
            Op::GreaterThan => push_binary(b, ">"),
            Op::GreaterEquals => push_binary(b, ">="),
            Op::In => push_binary(b, "in"),
            Op::InstanceOf => push_binary(b, "instanceof"),
            Op::IsTypeLate => push_binary(b, "is"),
            Op::AsTypeLate => push_binary(b, "as"),
            Op::BitNot => push_unary(b, "~"),
            Op::Negate | Op::NegateI => push_unary(b, "-"),
            Op::TypeOf => push_unary(b, "typeof"),
            Op::Not => {
                let e = b.pop();
                b.out.push(unary("!", e));
            }
            Op::Increment | Op::IncrementI => nudge(b, "+"),
            Op::Decrement | Op::DecrementI => nudge(b, "-"),
            Op::PushByte { value } => b.out.push(Expr::Int(*value as i8 as i64)),
            Op::PushShort { value } => b.out.push(Expr::Int(*value as i64)),
            Op::PushInt { value } => b.out.push(self.default_value(&DefaultValue::Int(*value))),
            Op::PushUint { value } => b.out.push(self.default_value(&DefaultValue::Uint(*value))),
            Op::PushDouble { value } => b.out.push(self.double(*value)),
            Op::PushString { value } => b.out.push(Expr::Str(self.string(*value))),
            Op::PushTrue => b.out.push(lit("true")),
            Op::PushFalse => b.out.push(lit("false")),
            Op::PushNull => b.out.push(lit("null")),
            Op::PushUndefined => b.out.push(lit("undefined")),
            Op::PushNaN => b.out.push(lit("NaN")),
            Op::PushNamespace { value } => b.out.push(Expr::Str(self.package_of(*value))),
            Op::HasNext2 { object_register, index_register } => b.out.push(Expr::HasNext(*object_register, *index_register)),
            Op::NextName | Op::NextValue => {
                let idx = take(b);
                let obj = take(b);
                b.out.push(Expr::Next(matches!(op, Op::NextValue), Box::new(obj), Box::new(idx)));
            }
            Op::HasNext => {
                let idx = take(b);
                let obj = take(b);
                b.out.push(call(name("hasnext"), vec![obj, idx]));
            }
            Op::Li8 | Op::Li16 | Op::Li32 | Op::Lf32 | Op::Lf64 | Op::Sxi1 | Op::Sxi8 | Op::Sxi16 => {
                let a = take(b);
                b.out.push(call(name(format!("{op:?}").to_lowercase()), vec![a]));
            }
            Op::Si8 | Op::Si16 | Op::Si32 | Op::Sf32 | Op::Sf64 => {
                let list = args(b, 2);
                b.stmts.push(Stmt::Expr(call(name(format!("{op:?}").to_lowercase()), list)));
            }
            Op::SetGlobalSlot { index } => {
                let v = take(b);
                b.stmts.push(Stmt::Expr(assign(name(format!("global{index}")), v)));
            }
            Op::GetGlobalSlot { index } => b.out.push(name(format!("global{index}"))),
            Op::DxnsLate => {
                let _ = b.pop();
            }
            _ => {}
        }
    }
}

fn dynamic(key: Expr) -> Expr {
    match key {
        Expr::Str(s) => lit(super::print::quote(&s)),
        other => other,
    }
}

fn cast(b: &mut Block, kind: &str, implicit: bool) -> Option<String> {
    let skip = implicit || matches!((kind, b.out.last().and_then(kind_of)), ("Number", Some("Number" | "int")) | ("int", Some("int")) | ("String", Some("String")) | ("uint", Some("int")));
    if !skip {
        let e = b.pop();
        let wrapped = match e {
            Expr::Dup(id, inner) => Expr::Dup(id, Box::new(call(name(kind), vec![*inner]))),
            other => call(name(kind), vec![other]),
        };
        b.out.push(wrapped);
    }

    Some(kind.to_string())
}

impl Frame<'_> {
    fn reg(&self, r: u32) -> String {
        self.names.get(&r).cloned().unwrap_or_else(|| format!("_loc{r}_"))
    }
}

fn find_temps(code: &BTreeMap<usize, Step>, starts: &[usize]) -> HashSet<usize> {
    let mut out = HashSet::new();
    let mut open: HashMap<u32, usize> = HashMap::new();
    for s in code.values() {
        if starts.binary_search(&s.at).is_ok() {
            open.clear();
        }

        match &s.op {
            Op::SetLocal { index } => {
                open.insert(*index, s.at);
            }
            Op::Kill { index } => out.extend(open.remove(index)),
            _ => {}
        }
    }

    out
}

fn switch_leaves(e: &Expr, subject: &mut Option<Expr>, out: &mut Vec<(Expr, i64)>) -> Option<i64> {
    match e {
        Expr::Int(n) => Some(*n),
        Expr::Cond(test, yes, no) => {
            let (value, on, yes, no) = match &**test {
                Expr::Binary("===", l, r) => (l, r, yes, no),
                Expr::Binary("!==", l, r) => (l, r, no, yes),
                _ => return None,
            };
            let same = subject.get_or_insert_with(|| (**on).clone()) == &**on;
            match **yes {
                Expr::Int(n) if same => out.push(((**value).clone(), n)),
                _ => return None,
            }

            switch_leaves(no, subject, out)
        }
        _ => None,
    }
}

fn fix_lookup(b: &mut Block) {
    let (e, cases) = match &b.term {
        Term::Switch(e @ Expr::Cond(..), cases) => (e, cases),
        _ => return,
    };
    let mut subject = None;
    let mut tests = Vec::new();
    let rest = switch_leaves(e, &mut subject, &mut tests);
    let (rest, mut on) = match (rest, subject) {
        (Some(r), Some(s)) => (r, s),
        _ => return,
    };
    let fallback = cases.last().map(|(_, t)| *t).unwrap_or(0);
    let target = |n: i64| usize::try_from(n).ok().and_then(|n| cases[..cases.len() - 1].get(n)).map(|(_, t)| *t).unwrap_or(fallback);
    let mut next: Vec<(Vec<Option<Expr>>, usize)> = tests.into_iter().map(|(v, n)| (vec![Some(v)], target(n))).collect();
    next.push((vec![None], target(rest)));
    if let Some(Stmt::Expr(Expr::Assign("=", to, _))) = b.stmts.last()
        && **to == on
        && let Some(Stmt::Expr(Expr::Assign(_, _, v))) = b.stmts.pop()
    {
        on = *v;
    }

    b.term = Term::Switch(on, next);
}

fn unscope(e: &mut Expr) {
    let next = match e {
        Expr::Member(obj, n) if matches!(**obj, Expr::Scope(_)) => name(n.clone()),
        _ => return,
    };
    *e = next;
}

fn xml_filter(body: &[Stmt], out: &mut Vec<Stmt>) -> bool {
    let (inner, value) = match body {
        [.., Stmt::With(v, inner)] => (inner, v),
        _ => return false,
    };
    let (test, list) = match inner.as_slice() {
        [Stmt::If(c, yes, _)] => match yes.as_slice() {
            [Stmt::Expr(Expr::Assign("=", to, _))] => match &**to {
                Expr::Index(list, _) => (c, (**list).clone()),
                _ => return false,
            },
            _ => return false,
        },
        _ => return false,
    };
    let mut source = None;
    for e in std::iter::once(value).cloned().chain(body.iter().filter_map(|s| match s {
        Stmt::Expr(e) => Some(e.clone()),
        _ => None,
    })) {
        let mut e = e;
        e.walk(&mut |x| {
            if let Expr::Next(_, o, _) = x {
                source = Some((**o).clone());
            }
        });
    }

    let source = match source {
        Some(s) => s,
        None => return false,
    };
    let find = |out: &[Stmt], want: &Expr| out.iter().rposition(|s| matches!(s, Stmt::Expr(Expr::Assign("=", to, _)) if **to == *want));
    let (at, from) = match (find(out, &list), find(out, &source)) {
        (Some(a), Some(b)) => (a, b),
        _ => return false,
    };
    let obj = match &out[from] {
        Stmt::Expr(Expr::Assign(_, _, v)) => (**v).clone(),
        _ => return false,
    };
    let filtered = member(obj, format!("({})", super::print::text(test)));
    let last = at.max(from);
    out[last] = Stmt::Expr(assign(list, filtered));
    out.remove(at.min(from));

    true
}

fn clean(body: &mut Vec<Stmt>, frame: &Frame) {
    super::ast::walk_exprs(body, &mut unscope);
    scrub(body, frame);
}

fn scrub(body: &mut Vec<Stmt>, frame: &Frame) {
    body.iter_mut().for_each(|s| s.bodies(&mut |b| scrub(b, frame)));
    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    for s in std::mem::take(body) {
        match s {
            Stmt::Expr(e) if e.is_pure() && !matches!(e, Expr::Func(_)) => {}
            Stmt::Expr(Expr::Call(f, list)) if *f == name("@with") && list.is_empty() => {
                let open = out.iter().rposition(|p| matches!(p, Stmt::Expr(Expr::Call(f, l)) if **f == name("@with") && !l.is_empty()));
                if let Some(i) = open {
                    let inner = out.split_off(i + 1);
                    if let Some(Stmt::Expr(Expr::Call(_, mut l))) = out.pop() {
                        out.push(Stmt::With(l.remove(0), inner));
                    }
                }
            }
            Stmt::While(label, test, inner) => {
                let next = for_in(label, test, inner, &mut out, frame);
                out.extend(Some(next).filter(|s| !matches!(s, Stmt::Comment(_))));
            }
            other => out.push(other),
        }
    }

    *body = out;
}

fn for_in(label: Option<usize>, test: Expr, mut body: Vec<Stmt>, out: &mut Vec<Stmt>, frame: &Frame) -> Stmt {
    let head = match body.first() {
        Some(Stmt::If(Expr::Unary("!", e), yes, _)) if matches!(yes.as_slice(), [Stmt::Break(None)]) => match **e {
            Expr::HasNext(o, i) => Some((o, i)),
            _ => None,
        },
        _ => None,
    };
    let (o, i) = match head {
        Some(h) => h,
        None => return Stmt::While(label, test, body),
    };
    if xml_filter(&body[1..], out) {
        lift(out, &name(frame.reg(i)), |v| *v == Expr::Int(0));

        return Stmt::Comment(String::new());
    }

    let lead = match body.get(1) {
        Some(Stmt::Expr(Expr::Assign("=", to, v))) => find_next(v).map(|each| ((**to).clone(), each)),
        _ => None,
    };
    let buried = lead.is_none().then(|| body.get_mut(1).and_then(dig_next)).flatten();
    let (key, each) = match lead.clone().or(buried) {
        Some(k) => k,
        None => return Stmt::While(label, test, body),
    };
    body.drain(..1 + lead.is_some() as usize);
    let (oname, iname) = (name(frame.reg(o)), name(frame.reg(i)));
    let obj = lift(out, &oname, |_| true).unwrap_or(oname);
    lift(out, &iname, |v| *v == Expr::Int(0));

    Stmt::ForIn { label, each, declare: false, key, kind: None, obj, body }
}

fn lift(out: &mut Vec<Stmt>, to: &Expr, fits: impl Fn(&Expr) -> bool) -> Option<Expr> {
    let from = out.len().saturating_sub(5);
    let hit = |s: &Stmt| matches!(s, Stmt::Expr(Expr::Assign("=", t, v)) if **t == *to && fits(v));
    let at = out[from..].iter().rposition(hit)? + from;

    match out.remove(at) {
        Stmt::Expr(Expr::Assign(_, _, v)) => Some(*v),
        _ => None,
    }
}

fn dig_next(s: &mut Stmt) -> Option<(Expr, bool)> {
    let mut found = None;
    s.own_exprs(&mut |e| e.walk(&mut |x| {
        let hit = match x {
            Expr::Assign("=", to, v) if found.is_none() => find_next(v).map(|each| ((**to).clone(), each)),
            _ => None,
        };
        if let Some((to, each)) = hit {
            *x = to.clone();
            found = Some((to, each));
        }
    }));

    found
}

fn find_next(e: &Expr) -> Option<bool> {
    match e {
        Expr::Next(each, ..) => Some(*each),
        Expr::Call(_, list) if list.len() == 1 => find_next(&list[0]),
        _ => None,
    }
}
