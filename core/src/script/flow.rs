use std::collections::{HashMap, HashSet};

use super::ast::{Case, Catch, Expr, Stmt, binary, each_expr, negate, undup};

#[derive(Clone, Debug)]
pub enum Term {
    Goto(usize),
    Cond(Expr, usize, usize),
    Switch(Expr, Vec<(Vec<Option<Expr>>, usize)>),
    ForIn(Expr, usize, usize),
    Try(usize, Vec<Handler>),
    Return(Option<Expr>),
    Throw(Expr),
    End,
}

#[derive(Clone, Debug)]
pub struct Handler {
    pub name: String,
    pub kind: Option<String>,
    pub target: usize,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub out: Vec<Expr>,
    pub used: usize,
    pub term: Term,
}

impl Default for Block {
    fn default() -> Block {
        Block { stmts: Vec::new(), out: Vec::new(), used: 0, term: Term::End }
    }
}

impl Block {
    pub fn pop(&mut self) -> Expr {
        self.out.pop().unwrap_or_else(|| {
            self.used += 1;

            Expr::Entry(self.used - 1)
        })
    }

    fn is_bare(&self) -> bool {
        self.stmts.is_empty() && self.out.is_empty() && self.used == 0
    }
}

impl Term {
    pub fn targets(&self) -> Vec<usize> {
        match self {
            Term::Goto(a) => vec![*a],
            Term::Cond(_, a, b) | Term::ForIn(_, a, b) => vec![*a, *b],
            Term::Switch(_, cases) => cases.iter().map(|(_, t)| *t).collect(),
            Term::Try(body, hs) => std::iter::once(*body).chain(hs.iter().map(|h| h.target)).collect(),
            _ => Vec::new(),
        }
    }

    pub fn retarget(&mut self, from: usize, to: usize) {
        let fix = |t: &mut usize| {
            if *t == from {
                *t = to;
            }
        };
        match self {
            Term::Goto(a) => fix(a),
            Term::Cond(_, a, b) | Term::ForIn(_, a, b) => {
                fix(a);
                fix(b);
            }
            Term::Switch(_, cases) => cases.iter_mut().for_each(|(_, t)| fix(t)),
            Term::Try(body, hs) => {
                fix(body);
                hs.iter_mut().for_each(|h| fix(&mut h.target));
            }
            _ => {}
        }
    }

    fn exprs(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        match self {
            Term::Cond(e, ..) | Term::ForIn(e, ..) | Term::Throw(e) | Term::Return(Some(e)) => f(e),
            Term::Switch(e, cases) => {
                f(e);
                cases.iter_mut().flat_map(|(t, _)| t.iter_mut().flatten()).for_each(f);
            }
            _ => {}
        }
    }
}

pub struct Graph {
    pub blocks: Vec<Block>,
    pub pinned: HashSet<usize>,
    pub exits: Vec<(usize, usize)>,
    preds: Vec<usize>,
}

fn plug(e: &mut Expr, below: &[Expr], used: usize) {
    e.walk(&mut |x| {
        if let Expr::Entry(n) = x {
            *x = match below.len().checked_sub(*n + 1) {
                Some(i) => below[i].clone(),
                None => Expr::Entry(*n - below.len() + used),
            };
        }
    });
}

fn joined(op: &'static str, a: Expr, b: Expr) -> Expr {
    binary(op, undup(a), undup(b))
}

fn spill_name(at: usize, i: usize) -> String {
    format!("_tmp{at}_{i}_")
}

fn merge(old: Vec<Expr>, new: &[Expr], at: usize) -> Vec<Expr> {
    old.into_iter().enumerate().map(|(i, e)| match new.get(i) {
        Some(n) if *n == e => e,
        _ => Expr::Name(spill_name(at, i)),
    }).collect()
}

impl Graph {
    pub fn new(blocks: Vec<Block>) -> Graph {
        Graph { preds: vec![0; blocks.len()], blocks, pinned: HashSet::new(), exits: Vec::new() }
    }

    pub fn landing(&self, mut t: usize) -> usize {
        for _ in 0..self.blocks.len() {
            match self.blocks[t].term {
                Term::Goto(next) if self.blocks[t].is_bare() && !self.pinned.contains(&t) => t = next,
                _ => return t,
            }
        }

        t
    }

    fn count_preds(&mut self) {
        self.preds = vec![0; self.blocks.len()];
        let mut seen = vec![false; self.blocks.len()];
        let mut todo = vec![0];
        self.preds[0] = 1;
        while let Some(b) = todo.pop() {
            if std::mem::replace(&mut seen[b], true) {
                continue;
            }

            for t in self.blocks[b].term.targets() {
                self.preds[t] += 1;
                todo.push(t);
            }
        }

        for (b, live) in seen.iter().enumerate() {
            if !live {
                self.blocks[b] = Block::default();
            }
        }
    }

    pub fn reduce(&mut self) {
        loop {
            self.count_preds();
            let mut changed = false;
            for b in (0..self.blocks.len()).rev() {
                while self.preds[b] > 0 && self.step(b) {
                    changed = true;
                }
            }

            if !changed {
                return;
            }
        }
    }

    fn step(&mut self, b: usize) -> bool {
        match self.blocks[b].term {
            Term::Goto(t) => self.thread(b, t) || self.absorb(b, t),
            Term::Cond(_, yes, no) => self.same(b, yes, no) || self.choose(b, yes, no) || self.short_circuit(b, yes, no) || self.joint_test(b, yes, no),
            _ => false,
        }
    }

    fn solo(&self, t: usize) -> bool {
        self.preds[t] == 1 && t != 0 && !self.pinned.contains(&t)
    }

    fn thread(&mut self, b: usize, t: usize) -> bool {
        if b == 0 || b == t || !self.blocks[b].is_bare() || self.pinned.contains(&b) {
            return false;
        }

        for block in &mut self.blocks {
            block.term.retarget(b, t);
        }

        self.preds[t] = self.preds[t] - 1 + self.preds[b];
        self.preds[b] = 0;

        true
    }

    fn absorb(&mut self, a: usize, b: usize) -> bool {
        if a == b || !self.solo(b) {
            return false;
        }

        let mut next = std::mem::take(&mut self.blocks[b]);
        self.preds[b] = 0;
        let head = &mut self.blocks[a];
        if next.used > 0 {
            let (below, used) = (&head.out, head.used);
            each_expr(&mut next.stmts, &mut |e| plug(e, below, used));
            next.out.iter_mut().for_each(|e| plug(e, below, used));
            next.term.exprs(&mut |e| plug(e, below, used));
            next.stmts.retain(|s| !matches!(s, Stmt::Expr(e) if e.is_pure() && !matches!(e, Expr::Entry(_))));
        }

        let have = head.out.len();
        head.used += next.used.saturating_sub(have);
        head.out.truncate(have.saturating_sub(next.used));
        head.out.append(&mut next.out);
        head.stmts.append(&mut next.stmts);
        head.term = next.term;

        true
    }

    fn same(&mut self, b: usize, yes: usize, no: usize) -> bool {
        if yes != no {
            return false;
        }

        let block = &mut self.blocks[b];
        if let Term::Cond(e, ..) = std::mem::replace(&mut block.term, Term::Goto(yes)) {
            block.stmts.extend(Some(undup(e)).filter(|e| !e.is_pure()).map(Stmt::Expr));
        }

        self.preds[yes] -= 1;

        true
    }

    fn lone_value(&self, t: usize) -> Option<usize> {
        let b = &self.blocks[t];
        let ok = self.solo(t) && b.stmts.is_empty() && b.used == 0 && b.out.len() == 1;

        match b.term {
            Term::Goto(next) if ok && next != t => Some(next),
            _ => None,
        }
    }

    fn choose(&mut self, b: usize, yes: usize, no: usize) -> bool {
        let join = match (self.lone_value(yes), self.lone_value(no)) {
            (Some(x), Some(y)) if x == y => x,
            _ => return false,
        };
        let mut take = |i: usize| std::mem::take(&mut self.blocks[i]).out.pop().map(undup);
        let (a, c) = (take(yes), take(no));
        self.preds[yes] = 0;
        self.preds[no] = 0;
        let test = std::mem::replace(&mut self.blocks[b].term, Term::Goto(join));
        if let (Term::Cond(e, ..), Some(a), Some(c)) = (test, a, c) {
            let e = undup(e);
            let value = match yes > no && flips(&e) {
                true => Expr::Cond(Box::new(negate(e)), Box::new(c), Box::new(a)),
                false => Expr::Cond(Box::new(e), Box::new(a), Box::new(c)),
            };
            self.blocks[b].out.push(value);
        }

        self.preds[join] -= 1;

        true
    }

    fn rhs_value(&self, t: usize, join: usize) -> bool {
        let b = &self.blocks[t];
        let drops = matches!(b.stmts.as_slice(), [] | [Stmt::Expr(Expr::Entry(0))]);

        self.solo(t) && drops && b.used == 1 && b.out.len() == 1 && matches!(b.term, Term::Goto(j) if j == join)
    }

    fn short_circuit(&mut self, b: usize, yes: usize, no: usize) -> bool {
        let block = &self.blocks[b];
        let (id, flipped) = match &block.term {
            Term::Cond(Expr::Dup(id, _), ..) => (*id, false),
            Term::Cond(Expr::Unary("!", inner), ..) => match **inner {
                Expr::Dup(id, _) => (id, true),
                _ => return false,
            },
            _ => return false,
        };
        if !matches!(block.out.last(), Some(Expr::Dup(x, _)) if *x == id) {
            return false;
        }

        let (on_true, on_false) = match flipped {
            true => (no, yes),
            false => (yes, no),
        };
        let (op, rhs, join) = match (self.rhs_value(on_true, on_false), self.rhs_value(on_false, on_true)) {
            (true, _) => ("&&", on_true, on_false),
            (_, true) => ("||", on_false, on_true),
            _ => return false,
        };
        let right = std::mem::take(&mut self.blocks[rhs]).out.pop();
        self.preds[rhs] = 0;
        self.preds[join] -= 1;
        let block = &mut self.blocks[b];
        block.term = Term::Goto(join);
        if let (Some(l), Some(r)) = (block.out.pop(), right) {
            block.out.push(joined(op, l, r));
        }

        true
    }

    fn joint_test(&mut self, a: usize, yes: usize, no: usize) -> bool {
        let inner = |t: usize| match &self.blocks[t] {
            Block { stmts, out, used: 0, term: Term::Cond(_, y, n) } if self.solo(t) && stmts.is_empty() && out.is_empty() => Some((*y, *n)),
            _ => None,
        };
        let plan = match (inner(yes), inner(no)) {
            (Some((y, n)), _) if n == no && yes != no => (yes, "&&", false, false, y, n),
            (Some((y, n)), _) if y == no && yes != no => (yes, "&&", false, true, n, y),
            (_, Some((y, n))) if y == yes => (no, "||", false, false, y, n),
            (_, Some((y, n))) if n == yes => (no, "&&", true, false, y, n),
            _ => return false,
        };
        let (b, op, flip_a, flip_b, y, n) = plan;
        let second = std::mem::take(&mut self.blocks[b]).term;
        let first = std::mem::replace(&mut self.blocks[a].term, Term::End);
        let turn = |e: Expr, flip: bool| match flip {
            true => negate(undup(e)),
            false => undup(e),
        };
        if let (Term::Cond(l, ..), Term::Cond(r, ..)) = (first, second) {
            self.blocks[a].term = Term::Cond(binary(op, turn(l, flip_a), turn(r, flip_b)), y, n);
        }

        let shared = match b == yes {
            true => no,
            false => yes,
        };
        self.preds[b] = 0;
        self.preds[shared] -= 1;

        true
    }

    pub fn settle(&mut self) {
        self.count_preds();
        let targets: Vec<Vec<usize>> = self.blocks.iter().map(|b| b.term.targets()).collect();
        let order = postorder(&targets);
        let mut entry: Vec<Option<Vec<Expr>>> = vec![None; self.blocks.len()];
        let mut exits: Vec<(usize, usize, Vec<Expr>)> = Vec::new();
        let mut visited = HashSet::new();
        entry[0] = Some(Vec::new());
        for &b in &order {
            visited.insert(b);
            let below = entry[b].take().unwrap_or_default();
            self.hand_down(b, &below);
            let next = match &self.blocks[b].term {
                Term::Try(body, _) => vec![*body],
                _ => targets[b].clone(),
            };
            if next.is_empty() {
                continue;
            }

            let held: Vec<Expr> = std::mem::take(&mut self.blocks[b].out).into_iter().map(undup).collect();
            for t in next.into_iter().filter(|t| !visited.contains(t)) {
                exits.push((b, t, held.clone()));
                entry[t] = Some(match entry[t].take() {
                    Some(old) => merge(old, &held, t),
                    None => held.clone(),
                });
            }
        }

        self.spill(&exits);
    }

    fn spill(&mut self, exits: &[(usize, usize, Vec<Expr>)]) {
        let mut wanted = HashSet::new();
        let mut note = |e: &mut Expr| e.walk(&mut |x| {
            if let Expr::Name(n) = x
                && n.starts_with("_tmp")
            {
                wanted.insert(n.clone());
            }
        });
        for b in &mut self.blocks {
            b.stmts.retain(|s| !matches!(s, Stmt::Expr(Expr::Name(n)) if n.starts_with("_tmp")));
            each_expr(&mut b.stmts, &mut note);
            b.out.iter_mut().for_each(&mut note);
            b.term.exprs(&mut note);
        }

        for (from, to, held) in exits {
            for (i, v) in held.iter().enumerate() {
                let n = spill_name(*to, i);
                if wanted.contains(&n) && *v != Expr::Name(n.clone()) {
                    self.blocks[*from].stmts.push(Stmt::Expr(super::ast::assign(Expr::Name(n), v.clone())));
                }
            }
        }
    }

    fn hand_down(&mut self, t: usize, below: &[Expr]) {
        let block = &mut self.blocks[t];
        each_expr(&mut block.stmts, &mut |e| plug(e, below, 0));
        block.out.iter_mut().for_each(|e| plug(e, below, 0));
        block.term.exprs(&mut |e| plug(e, below, 0));
        let keep = below.len().saturating_sub(block.used);
        block.used = block.used.saturating_sub(below.len());
        block.out.splice(0..0, below[..keep].iter().cloned());
    }

    pub fn structure(mut self) -> Vec<Stmt> {
        self.count_preds();
        let shape = Shape::of(&self);
        let mut w = Writer { g: self, shape, scopes: Vec::new(), done: HashSet::new(), used_labels: HashSet::new(), copies: HashMap::new(), depth: 0 };

        w.node(0, None)
    }
}

struct Shape {
    rpo: Vec<usize>,
    kids: Vec<Vec<usize>>,
    joins: Vec<bool>,
    meets: Vec<usize>,
    heads: Vec<bool>,
    follow: Vec<Option<usize>>,
}

const NONE: usize = usize::MAX;

impl Shape {
    fn of(g: &Graph) -> Shape {
        let n = g.blocks.len();
        let targets: Vec<Vec<usize>> = g.blocks.iter().map(|b| b.term.targets()).collect();
        let order = postorder(&targets);
        let mut rpo = vec![NONE; n];
        order.iter().enumerate().for_each(|(i, b)| rpo[*b] = i);
        let mut preds = vec![Vec::new(); n];
        for &b in &order {
            targets[b].iter().for_each(|t| preds[*t].push(b));
        }

        let idom = dominators(&order, &rpo, &preds);
        let dominates = |a: usize, mut b: usize| {
            while rpo[b] > rpo[a] {
                b = idom[b];
            }

            a == b
        };

        let mut heads = vec![false; n];
        let mut joins = vec![false; n];
        let mut meets = vec![0; n];
        let mut body: Vec<HashSet<usize>> = vec![HashSet::new(); n];
        for &b in &order {
            let forward = preds[b].iter().filter(|p| rpo[**p] < rpo[b]).count();
            meets[b] = preds[b].iter().filter(|p| rpo[**p] < rpo[b]).collect::<HashSet<_>>().len();
            let opens_try = preds[b].iter().any(|p| matches!(g.blocks[*p].term, Term::Try(first, _) if first == b));
            joins[b] = forward > 1 || (g.pinned.contains(&b) && !opens_try);
            for &p in preds[b].iter().filter(|p| rpo[**p] >= rpo[b] && dominates(b, **p)) {
                heads[b] = true;
                gather(b, p, &preds, &mut body[b]);
            }
        }

        let mut follow = vec![None; n];
        let mut parent = idom.clone();
        let loops: Vec<usize> = order.iter().copied().filter(|b| heads[*b]).collect();
        for &h in loops.iter().rev() {
            let inside = &body[h];
            let exits: Vec<usize> = inside.iter().flat_map(|b| targets[*b].iter().copied()).filter(|t| !inside.contains(t)).collect();
            let meeting = order.iter().copied().filter(|t| joins[*t] && !inside.contains(t) && parent[*t] != NONE && inside.contains(&idom[*t])).max_by_key(|t| rpo[*t]);
            let from_head = targets[h].iter().copied().find(|t| exits.contains(t)).filter(|_| targets[h].len() == 2);
            let owned = exits.iter().copied().filter(|t| dominates(h, *t)).max_by_key(|t| rpo[*t]);
            let far = exits.iter().copied().max_by_key(|t| rpo[*t]);
            let pick = meeting.or(from_head).or(owned).or(far);
            follow[h] = pick;
            if let Some(f) = pick.filter(|f| dominates(h, *f)) {
                parent[f] = NONE;
            }
        }

        for &(from, to) in g.exits.iter().filter(|(f, t)| rpo[*f] != NONE && rpo[*t] != NONE && dominates(*f, *t) && f != t) {
            if parent[to] != NONE {
                parent[to] = from;
                joins[to] = true;
            }
        }

        let mut kids = vec![Vec::new(); n];
        for &b in order.iter().skip(1).filter(|b| parent[**b] != NONE) {
            kids[parent[b]].push(b);
        }

        Shape { rpo, kids, joins, meets, heads, follow }
    }
}

fn postorder(targets: &[Vec<usize>]) -> Vec<usize> {
    let mut seen = vec![false; targets.len()];
    let mut out = Vec::new();
    let mut stack = vec![(0, 0)];
    seen[0] = true;
    while let Some((b, i)) = stack.pop() {
        let list = &targets[b];
        if i >= list.len() {
            out.push(b);
            continue;
        }

        stack.push((b, i + 1));
        let t = list[list.len() - 1 - i];
        if !std::mem::replace(&mut seen[t], true) {
            stack.push((t, 0));
        }
    }

    out.reverse();

    out
}

fn dominators(order: &[usize], rpo: &[usize], preds: &[Vec<usize>]) -> Vec<usize> {
    let mut idom = vec![NONE; rpo.len()];
    idom[order[0]] = order[0];
    let meet = |idom: &[usize], mut a: usize, mut b: usize| {
        while a != b {
            while rpo[a] > rpo[b] {
                a = idom[a];
            }

            while rpo[b] > rpo[a] {
                b = idom[b];
            }
        }

        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().skip(1) {
            let best = preds[b].iter().copied().filter(|p| idom[*p] != NONE).reduce(|a, p| meet(&idom, a, p)).unwrap_or(NONE);
            changed |= idom[b] != best;
            idom[b] = best;
        }
    }

    idom
}

fn gather(head: usize, tail: usize, preds: &[Vec<usize>], body: &mut HashSet<usize>) {
    body.insert(head);
    let mut todo = vec![tail];
    while let Some(b) = todo.pop() {
        if body.insert(b) {
            todo.extend(&preds[b]);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Loop { head: usize, follow: Option<usize> },
    Switch { follow: Option<usize> },
    Block { follow: usize },
}

fn loop_label(head: usize) -> usize {
    head * 2
}

fn block_label(join: usize) -> usize {
    join * 2 + 1
}

struct Writer {
    g: Graph,
    shape: Shape,
    scopes: Vec<Scope>,
    done: HashSet<usize>,
    used_labels: HashSet<usize>,
    copies: HashMap<usize, Block>,
    depth: usize,
}

impl Writer {
    fn node(&mut self, b: usize, fall: Option<usize>) -> Vec<Stmt> {
        if !self.done.insert(b) {
            return self.again(b, fall);
        }

        if matches!(self.g.blocks[b].term, Term::Return(_) | Term::Throw(_) | Term::End | Term::Goto(_) | Term::Cond(..)) {
            self.copies.insert(b, self.g.blocks[b].clone());
        }

        if !self.shape.heads[b] {
            return self.inside(b, fall);
        }

        let follow = self.shape.follow[b];
        self.scopes.push(Scope::Loop { head: b, follow });
        let body = match self.g.blocks[b].term {
            Term::ForIn(..) => Vec::new(),
            _ => self.inside(b, Some(b)),
        };
        let mut out = match std::mem::replace(&mut self.g.blocks[b].term, Term::End) {
            Term::ForIn(e, yes, _) => {
                let mut pre = std::mem::take(&mut self.g.blocks[b].stmts);
                let inner = self.within_body(b, yes);
                pre.push(self.for_in(b, e, inner));

                pre
            }
            _ => vec![Stmt::While(self.label(b), super::ast::lit("true"), body)],
        };
        self.scopes.pop();
        if let Some(f) = follow {
            let rest = self.jump(f, fall);
            out.extend(rest);
        }

        out
    }

    fn again(&mut self, b: usize, fall: Option<usize>) -> Vec<Stmt> {
        let copy = match self.copies.get(&b) {
            Some(c) if self.depth < 6 && !self.shape.heads[b] => c.clone(),
            _ => return vec![Stmt::Comment(format!("goto block {b}: irregular control flow"))],
        };
        self.g.blocks[b] = copy;
        self.depth += 1;
        let out = self.straight(b, fall);
        self.depth -= 1;

        out
    }

    fn within_body(&mut self, b: usize, first: usize) -> Vec<Stmt> {
        let joins = self.joins_of(b);

        self.nest(&joins, Some(b), &mut |w, fall| w.jump(first, fall))
    }

    fn for_in(&mut self, b: usize, e: Expr, body: Vec<Stmt>) -> Stmt {
        let (key, obj) = match e {
            Expr::Assign(_, k, o) => (*k, *o),
            other => (super::ast::name("_key_"), other),
        };

        Stmt::ForIn { label: self.label(b), each: false, declare: false, key, kind: None, obj, body }
    }

    fn label(&self, at: usize) -> Option<usize> {
        Some(loop_label(at)).filter(|l| self.used_labels.contains(l))
    }

    fn joins_of(&self, b: usize) -> Vec<usize> {
        let mut list: Vec<usize> = self.shape.kids[b].iter().copied().filter(|k| self.shape.joins[*k]).collect();
        list.sort_by_key(|k| self.shape.rpo[*k]);

        list
    }

    fn inside(&mut self, b: usize, fall: Option<usize>) -> Vec<Stmt> {
        let mut joins = self.joins_of(b);
        if let Term::Switch(_, cases) = &self.g.blocks[b].term {
            let targets: HashSet<usize> = cases.iter().map(|(_, t)| *t).collect();
            let last = joins.last().copied().filter(|l| targets.contains(l) && (self.shape.meets[*l] > 2 || cases.iter().any(|(t, to)| to == l && t.iter().all(Option::is_none))));
            joins.retain(|j| !targets.contains(j) || Some(*j) == last);
        }

        self.nest(&joins, fall, &mut |w, fall| w.straight(b, fall))
    }

    fn nest(&mut self, joins: &[usize], fall: Option<usize>, first: &mut dyn FnMut(&mut Writer, Option<usize>) -> Vec<Stmt>) -> Vec<Stmt> {
        let (last, rest) = match joins.split_last() {
            Some((l, r)) => (*l, r),
            None => return first(self, fall),
        };
        self.scopes.push(Scope::Block { follow: last });
        let mut out = self.nest(rest, Some(last), first);
        self.scopes.pop();
        if self.used_labels.contains(&block_label(last)) {
            out = vec![Stmt::Labeled(block_label(last), out)];
        }

        let tail = self.node(last, fall);
        out.extend(tail);

        out
    }

    fn jump(&mut self, t: usize, fall: Option<usize>) -> Vec<Stmt> {
        if Some(t) == fall || t == NONE {
            return Vec::new();
        }

        let mut crossed = false;
        for i in (0..self.scopes.len()).rev() {
            match self.scopes[i] {
                Scope::Loop { head, follow } => {
                    if head == t {
                        return vec![Stmt::Continue(self.mark(loop_label(head), crossed && self.inner_loop(i)))];
                    }

                    if follow == Some(t) {
                        return vec![Stmt::Break(self.mark(loop_label(head), crossed))];
                    }

                    crossed = true;
                }
                Scope::Switch { follow } => {
                    if follow == Some(t) && !crossed {
                        return vec![Stmt::Break(None)];
                    }

                    crossed = true;
                }
                Scope::Block { follow } if follow == t => return vec![Stmt::Break(self.mark(block_label(t), true))],
                Scope::Block { .. } => {}
            }
        }

        self.node(t, fall)
    }

    fn inner_loop(&self, from: usize) -> bool {
        self.scopes[from + 1..].iter().any(|s| matches!(s, Scope::Loop { .. }))
    }

    fn mark(&mut self, at: usize, needed: bool) -> Option<usize> {
        if !needed {
            return None;
        }

        self.used_labels.insert(at);

        Some(at)
    }

    fn straight(&mut self, b: usize, fall: Option<usize>) -> Vec<Stmt> {
        let mut out = std::mem::take(&mut self.g.blocks[b].stmts);
        out.extend(std::mem::take(&mut self.g.blocks[b].out).into_iter().filter(|e| !matches!(e, Expr::Dup(..)) && !e.is_pure()).map(Stmt::Expr));
        let term = std::mem::replace(&mut self.g.blocks[b].term, Term::End);
        match term {
            Term::Goto(t) => out.extend(self.jump(t, fall)),
            Term::Cond(e, yes, no) => {
                let turn = yes > no && flips(&e);
                let a = self.jump(yes, fall);
                let c = self.jump(no, fall);
                match turn {
                    true => push_if(&mut out, negate(undup(e)), c, a),
                    false => push_if(&mut out, undup(e), a, c),
                }
            }
            Term::Switch(e, cases) => {
                let s = self.switch(undup(e), cases, fall);
                out.push(s);
            }
            Term::ForIn(e, yes, no) => {
                let mut body = self.jump(yes, None);
                body.push(Stmt::Break(None));
                let s = self.for_in(b, e, body);
                out.push(s);
                out.extend(self.jump(no, fall));
            }
            Term::Try(body, handlers) => {
                let inner = self.jump(body, fall);
                let catches = handlers.into_iter().map(|h| Catch { name: h.name, kind: h.kind, body: self.jump(h.target, fall) }).collect();
                out.push(Stmt::Try(inner, catches, None));
            }
            Term::Return(e) => out.push(Stmt::Return(e.map(undup))),
            Term::Throw(e) => out.push(Stmt::Throw(undup(e))),
            Term::End if fall.is_some() => out.push(Stmt::Return(None)),
            Term::End => {}
        }

        out
    }

    fn switch(&mut self, e: Expr, cases: Vec<(Vec<Option<Expr>>, usize)>, fall: Option<usize>) -> Stmt {
        let mut groups: Vec<(Vec<Option<Expr>>, usize)> = Vec::new();
        for (tests, t) in cases {
            match groups.iter_mut().find(|(_, g)| *g == t) {
                Some((list, _)) => list.extend(tests),
                None => groups.push((tests, t)),
            }
        }

        groups.sort_by_key(|(_, t)| self.shape.rpo[*t]);
        groups.retain(|(tests, t)| !(Some(*t) == fall && tests.iter().all(Option::is_none)));
        self.scopes.push(Scope::Switch { follow: fall });
        let mut out: Vec<Case> = Vec::new();
        for i in 0..groups.len() {
            let next = groups.get(i + 1).map(|(_, n)| *n).unwrap_or(NONE);
            let body = self.jump(groups[i].1, Some(next));
            out.push(Case { tests: std::mem::take(&mut groups[i].0), body });
        }

        self.scopes.pop();

        Stmt::Switch(None, e, out)
    }
}

fn flips(e: &Expr) -> bool {
    match e {
        Expr::Dup(_, inner) => flips(inner),
        Expr::Binary(op, ..) => matches!(*op, "==" | "!=" | "===" | "!=="),
        Expr::Lit(_) => false,
        _ => true,
    }
}

fn push_if(out: &mut Vec<Stmt>, test: Expr, yes: Vec<Stmt>, no: Vec<Stmt>) {
    if yes.is_empty() && no.is_empty() {
        out.extend(Some(test).filter(|e| !e.is_pure()).map(Stmt::Expr));
        return;
    }

    if yes.is_empty() {
        out.push(Stmt::If(negate(test), no, Vec::new()));
        return;
    }

    if super::ast::ends(&yes) {
        out.push(Stmt::If(test, yes, Vec::new()));
        out.extend(no);
        return;
    }

    if super::ast::ends(&no) {
        out.push(Stmt::If(negate(test), no, Vec::new()));
        out.extend(yes);
        return;
    }

    out.push(Stmt::If(test, yes, no));
}
