use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};

const ROUNDS: usize = 60;
const STEPS: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Undefined,
    Null,
    Bool(bool),
    Int(i32),
    Num(f64),
    Str(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Math {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Ushr,
    Less,
    LessEq,
    More,
    MoreEq,
    Same,
    Strict,
    BothTrue,
    AnyTrue,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum One {
    Not,
    Neg,
    Inc,
    Dec,
    BitNot,
    ToBool,
    ToInt,
    ToNum,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Const(Val),
    Value,
    One(One),
    Two(Math),
    Dup,
    Swap,
    Pop,
    Nop,
    Get(u32),
    Set(u32),
    Touch(u32),
    Raw,
}

#[derive(Clone, Debug)]
pub struct Ins {
    pub what: What,
    pub raw: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
pub struct Test {
    pub by: Option<Math>,
    pub sense: bool,
    pub code: u8,
}

#[derive(Clone, Debug)]
pub enum Term {
    Goto(usize),
    Cond(Test, usize, usize),
    Switch(Vec<usize>),
    Stop,
    Broken,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub home: (usize, usize),
    pub zone: usize,
    pub ins: Vec<Ins>,
    pub term: Term,
}

pub trait Machine {
    fn shape(&mut self, _out: &mut Vec<Ins>, _next: &Ins) -> bool {
        false
    }

    fn mark(&self, _out: &mut Vec<u8>) {}

    fn text_truth(&self) -> bool;
    fn put(&mut self, out: &mut Vec<u8>, list: &[Ins]) -> Result<()>;
    fn jump(&self, out: &mut Vec<u8>) -> Fix;
    fn cond(&self, out: &mut Vec<u8>, test: &Test, flip: bool) -> Fix;
    fn switch(&self, _out: &mut Vec<u8>, _n: usize) -> Vec<Fix> {
        Vec::new()
    }

    fn patch(&self, out: &mut [u8], fix: &Fix, to: usize) -> Result<()>;
}

pub struct Fix {
    pub at: usize,
    pub base: usize,
}

pub struct Graph {
    pub blocks: Vec<Block>,
    pub keep: Vec<usize>,
    pub known: HashMap<u32, Val>,
    pub solved: usize,
    pub odd: bool,
}

fn num(v: &Val) -> Option<f64> {
    match v {
        Val::Int(i) => Some(*i as f64),
        Val::Num(n) => Some(*n),
        Val::Bool(b) => Some(*b as u8 as f64),
        _ => None,
    }
}

pub fn from_num(n: f64) -> Val {
    let whole = n.fract() == 0.0 && n.abs() <= i32::MAX as f64 && !(n == 0.0 && n.is_sign_negative());

    match whole {
        true => Val::Int(n as i32),
        false => Val::Num(n),
    }
}

fn int(n: f64) -> i32 {
    match n.is_finite() {
        true => (n.trunc() % 4294967296.0) as i64 as i32,
        false => 0,
    }
}

pub fn two(op: Math, l: &Val, r: &Val) -> Option<Val> {
    if let (Math::Same | Math::Strict, Val::Str(a), Val::Str(b)) = (op, l, r) {
        return Some(Val::Bool(a == b));
    }

    let same_kind = matches!((l, r), (Val::Bool(_), Val::Bool(_))) || !matches!(l, Val::Bool(_)) && !matches!(r, Val::Bool(_));
    if op == Math::Strict && !same_kind {
        return None;
    }

    let (a, b) = (num(l)?, num(r)?);
    let (i, j) = (int(a), int(b));
    let out = match op {
        Math::Add => from_num(a + b),
        Math::Sub => from_num(a - b),
        Math::Mul => from_num(a * b),
        Math::Div => from_num(a / b),
        Math::Mod => from_num(a % b),
        Math::And => Val::Int(i & j),
        Math::Or => Val::Int(i | j),
        Math::Xor => Val::Int(i ^ j),
        Math::Shl => Val::Int(i.wrapping_shl(j as u32 & 31)),
        Math::Shr => Val::Int(i.wrapping_shr(j as u32 & 31)),
        Math::Ushr => from_num((i as u32).wrapping_shr(j as u32 & 31) as f64),
        Math::Less => Val::Bool(a < b),
        Math::LessEq => Val::Bool(a <= b),
        Math::More => Val::Bool(a > b),
        Math::MoreEq => Val::Bool(a >= b),
        Math::Same | Math::Strict => Val::Bool(a == b),
        Math::BothTrue => Val::Bool(a != 0.0 && b != 0.0),
        Math::AnyTrue => Val::Bool(a != 0.0 || b != 0.0),
    };

    Some(out)
}

pub fn truth(v: &Val, text: bool) -> Option<bool> {
    match v {
        Val::Undefined | Val::Null => Some(false),
        Val::Str(s) => text.then_some(!s.is_empty()),
        v => num(v).map(|n| n != 0.0 && !n.is_nan()),
    }
}

pub fn one(op: One, v: &Val, text: bool) -> Option<Val> {
    let out = match op {
        One::Not => Val::Bool(!truth(v, text)?),
        One::ToBool => Val::Bool(truth(v, text)?),
        One::Neg => from_num(-num(v)?),
        One::Inc => from_num(num(v)? + 1.0),
        One::Dec => from_num(num(v)? - 1.0),
        One::BitNot => Val::Int(!int(num(v)?)),
        One::ToInt => Val::Int(int(num(v)?)),
        One::ToNum => from_num(num(v)?),
    };

    Some(out)
}

fn tail(list: &[Ins], back: usize) -> Option<&Val> {
    match list.get(list.len().checked_sub(back)?).map(|i| &i.what) {
        Some(What::Const(v)) => Some(v),
        _ => None,
    }
}

pub fn fresh(v: Val) -> Ins {
    Ins { what: What::Const(v), raw: Vec::new() }
}

fn light(i: &Ins) -> bool {
    matches!(i.what, What::Const(_) | What::Value)
}

fn decide(test: &Test, list: &[Ins], text: bool) -> Option<(bool, usize)> {
    let (hit, n) = match test.by {
        None => (truth(tail(list, 1)?, text)?, 1),
        Some(op) => (two(op, tail(list, 2)?, tail(list, 1)?)? == Val::Bool(true), 2),
    };

    Some((hit == test.sense, n))
}

struct Walk {
    stack: Vec<Ins>,
    vars: Vec<(u32, Ins)>,
    turns: usize,
}

impl Walk {
    fn step(&mut self, i: &Ins, text: bool) -> Option<()> {
        match &i.what {
            What::Const(_) => self.stack.push(i.clone()),
            What::Nop => {}
            What::Pop => drop(self.stack.pop()?),
            What::Dup => self.stack.push(self.stack.last()?.clone()),
            What::Swap => {
                let n = self.stack.len();
                if n < 2 {
                    return None;
                }

                self.stack.swap(n - 1, n - 2);
            }
            What::Get(v) => {
                let hit = self.vars.iter().find(|(k, _)| k == v)?.1.clone();
                self.stack.push(hit);
            }
            What::Set(v) => {
                let new = self.stack.pop()?;
                self.vars.retain(|(k, _)| k != v);
                self.vars.push((*v, new));
            }
            What::One(op) => {
                let made = one(*op, tail(&self.stack, 1)?, text)?;
                self.stack.pop();
                self.stack.push(fresh(made));
            }
            What::Two(op) => {
                let n = self.stack.len().checked_sub(2)?;
                let made = two(*op, tail(&self.stack, 2)?, tail(&self.stack, 1)?)?;
                self.stack.truncate(n);
                self.stack.push(fresh(made));
            }
            What::Value | What::Touch(_) | What::Raw => return None,
        }

        Some(())
    }

    fn turn(&mut self, term: &Term, text: bool) -> Option<usize> {
        let (test, yes, no) = match term {
            Term::Goto(t) => return Some(*t),
            Term::Cond(test, yes, no) => (test, *yes, *no),
            _ => return None,
        };
        let (hit, n) = decide(test, &self.stack, text)?;
        self.stack.truncate(self.stack.len() - n);
        self.turns += 1;

        Some(match hit {
            true => yes,
            false => no,
        })
    }
}

impl Graph {
    pub fn new(blocks: Vec<Block>, keep: Vec<usize>, odd: bool) -> Graph {
        Graph { blocks, keep, known: HashMap::new(), solved: 0, odd }
    }

    pub fn targets(t: &Term) -> Vec<usize> {
        match t {
            Term::Goto(a) => vec![*a],
            Term::Cond(_, a, b) => vec![*a, *b],
            Term::Switch(l) => l.clone(),
            Term::Stop | Term::Broken => Vec::new(),
        }
    }

    pub fn live(&self) -> Vec<usize> {
        let mut seen = HashSet::new();
        let mut todo: Vec<usize> = std::iter::once(0).chain(self.keep.iter().copied()).collect();
        while let Some(b) = todo.pop() {
            if seen.insert(b) {
                todo.extend(Graph::targets(&self.blocks[b].term));
            }
        }

        let mut out: Vec<usize> = seen.into_iter().collect();
        out.sort_by_key(|b| self.blocks[*b].home);

        out
    }

    fn fold(&mut self, b: usize, m: &mut dyn Machine) {
        let text = m.text_truth();
        let list = std::mem::take(&mut self.blocks[b].ins);
        let mut out: Vec<Ins> = Vec::with_capacity(list.len());
        for i in list {
            if !m.shape(&mut out, &i) {
                push(&mut out, i, &self.known, text);
            }
        }

        if let Term::Cond(test, yes, no) = self.blocks[b].term
            && let Some((hit, n)) = decide(&test, &out, text)
        {
            out.truncate(out.len() - n);
            self.solved += 1;
            self.blocks[b].term = Term::Goto(match hit {
                true => yes,
                false => no,
            });
        }

        self.blocks[b].ins = out;
    }

    fn landing(&self, mut t: usize) -> usize {
        for _ in 0..64 {
            match &self.blocks[t] {
                Block { ins, term: Term::Goto(n), .. } if ins.is_empty() && *n != t => t = *n,
                _ => break,
            }
        }

        t
    }

    fn thread(&mut self) {
        for b in 0..self.blocks.len() {
            let mut term = self.blocks[b].term.clone();
            match &mut term {
                Term::Goto(a) => *a = self.landing(*a),
                Term::Cond(_, x, y) => (*x, *y) = (self.landing(*x), self.landing(*y)),
                Term::Switch(l) => l.iter_mut().for_each(|t| *t = self.landing(*t)),
                Term::Stop | Term::Broken => {}
            }

            self.blocks[b].term = term;
        }
    }

    fn merge(&mut self) -> bool {
        let live = self.live();
        let mut into = vec![0usize; self.blocks.len()];
        into[0] += 1;
        self.keep.iter().for_each(|k| into[*k] += 1);
        live.iter().flat_map(|b| Graph::targets(&self.blocks[*b].term)).for_each(|t| into[t] += 1);
        let mut any = false;
        for b in live {
            while let Term::Goto(t) = self.blocks[b].term {
                if t == b || into[t] != 1 || self.blocks[t].zone != self.blocks[b].zone || self.blocks[t].home.0 == usize::MAX {
                    break;
                }

                let more = std::mem::take(&mut self.blocks[t].ins);
                let term = std::mem::replace(&mut self.blocks[t].term, Term::Stop);
                into[t] = 0;
                self.blocks[b].ins.extend(more);
                self.blocks[b].term = term;
                any = true;
            }
        }

        any
    }

    fn walk(&mut self, b: usize, m: &dyn Machine) -> bool {
        let text = m.text_truth();
        let from = self.blocks[b].ins.iter().rposition(|i| matches!(i.what, What::Raw | What::Value | What::Touch(_))).map(|i| i + 1).unwrap_or(0);
        let mut w = Walk { stack: Vec::new(), vars: Vec::new(), turns: 0 };
        let (mut at, mut idx, mut steps) = (b, from, 0);
        let mut best = None;
        loop {
            steps += 1;
            if steps > STEPS {
                return false;
            }

            let block = &self.blocks[at];
            if let Some(i) = block.ins.get(idx) {
                if w.step(i, text).is_none() {
                    break;
                }

                idx += 1;
                continue;
            }

            let before = w.turns;
            match w.turn(&block.term, text) {
                Some(t) => (at, idx) = (t, 0),
                None => break,
            }

            if w.turns > before {
                best = Some(steps);
            }
        }

        if best.is_none() || at == b {
            return false;
        }

        let land = self.split(at, idx);
        let me = &mut self.blocks[b];
        me.ins.truncate(from);
        for (v, val) in w.vars {
            me.ins.push(val);
            me.ins.push(Ins { what: What::Set(v), raw: Vec::new() });
        }

        me.ins.extend(w.stack);
        me.term = Term::Goto(land);
        self.solved += w.turns;

        true
    }

    fn split(&mut self, b: usize, idx: usize) -> usize {
        if idx == 0 {
            return b;
        }

        let seq = self.blocks.len();
        let old = &mut self.blocks[b];
        let ins = old.ins.split_off(idx);
        let term = std::mem::replace(&mut old.term, Term::Goto(seq));
        let next = Block { home: (old.home.0, seq), zone: old.zone, ins, term };
        self.blocks.push(next);

        seq
    }

    fn spread(&mut self, params: u32) {
        let mut sets: HashMap<u32, usize> = HashMap::new();
        for i in self.live().into_iter().flat_map(|b| &self.blocks[b].ins) {
            match i.what {
                What::Set(v) => *sets.entry(v).or_default() += 1,
                What::Touch(v) => *sets.entry(v).or_default() += 2,
                _ => {}
            }
        }

        if self.blocks[0].zone != 0 {
            return;
        }

        let mut read = HashSet::new();
        let list = &self.blocks[0].ins;
        for (n, i) in list.iter().enumerate() {
            if let What::Get(v) = i.what {
                read.insert(v);
            }

            if let (What::Set(v), Some(Ins { what: What::Const(val), .. })) = (&i.what, n.checked_sub(1).map(|p| &list[p]))
                && sets.get(v) == Some(&1)
                && *v >= params
                && !matches!(val, Val::Str(_))
                && !read.contains(v)
            {
                self.known.insert(*v, val.clone());
            }
        }
    }

    fn drop_unread(&mut self, gone: &dyn Fn(u32) -> bool) {
        for b in &mut self.blocks {
            let mut out: Vec<Ins> = Vec::with_capacity(b.ins.len());
            for i in std::mem::take(&mut b.ins) {
                let dead = matches!(i.what, What::Set(v) if gone(v));
                match (dead, out.last().is_some_and(light)) {
                    (true, true) => drop(out.pop()),
                    _ => out.push(i),
                }
            }

            b.ins = out;
        }
    }

    fn is_machine(&self, least: usize) -> bool {
        let mut seen: HashMap<u32, (HashSet<String>, bool)> = HashMap::new();
        let mut tests = 0;
        for b in self.live() {
            let list = &self.blocks[b].ins;
            for (n, i) in list.iter().enumerate() {
                if let What::Set(v) = i.what {
                    let slot = seen.entry(v).or_default();
                    match n.checked_sub(1).map(|p| &list[p].what) {
                        Some(What::Const(c)) => drop(slot.0.insert(format!("{c:?}"))),
                        _ => slot.1 = true,
                    }
                }
            }

            let list = match list.split_last() {
                Some((Ins { what: What::Two(_), .. }, rest)) => rest,
                _ => list.as_slice(),
            };
            let pair = matches!(list, [.., Ins { what: What::Get(_), .. }, Ins { what: What::Const(_), .. }] | [.., Ins { what: What::Const(_), .. }, Ins { what: What::Get(_), .. }]);
            tests += (pair && matches!(self.blocks[b].term, Term::Cond(..))) as usize;
        }

        tests >= least && seen.values().any(|(vals, loose)| !loose && vals.len() >= least)
    }

    pub fn simplify(&mut self, m: &mut dyn Machine, params: Option<u32>, gone: &dyn Fn(u32) -> bool) -> bool {
        let least = match params {
            Some(_) => 3,
            None => 1,
        };
        for round in 0..ROUNDS {
            let before = self.solved;
            self.thread();
            let mut moved = self.merge();
            for b in self.live() {
                self.fold(b, m);
            }

            if let Some(p) = params {
                self.spread(p);
            }

            let shady = self.odd || self.solved > 0 || (round == 0 && self.is_machine(least));
            if shady {
                self.odd |= self.solved == 0 && round == 0;
                for b in self.live() {
                    moved |= self.walk(b, m);
                }
            }

            if !moved && self.solved == before && round > 1 {
                break;
            }
        }

        let used: HashSet<u32> = self.live().into_iter().flat_map(|b| &self.blocks[b].ins).filter_map(|i| match i.what {
            What::Get(v) | What::Touch(v) => Some(v),
            _ => None,
        }).collect();
        self.drop_unread(&|v| gone(v) && !used.contains(&v));

        self.solved > 0 || self.odd
    }

    pub fn emit(&self, m: &mut dyn Machine) -> Result<(Vec<u8>, HashMap<usize, usize>)> {
        let order = self.live();
        let mut out = Vec::new();
        let mut spots = HashMap::new();
        let mut fixes: Vec<(Fix, usize)> = Vec::new();
        let rank: HashMap<usize, usize> = order.iter().enumerate().map(|(n, b)| (*b, n)).collect();
        let back: HashSet<usize> = order.iter().flat_map(|b| Graph::targets(&self.blocks[*b].term).into_iter().filter(|t| rank[t] <= rank[b]).collect::<Vec<_>>()).collect();
        for (n, b) in order.iter().enumerate() {
            let next = order.get(n + 1).copied();
            let block = &self.blocks[*b];
            spots.insert(*b, out.len());
            if back.contains(b) {
                m.mark(&mut out);
            }

            m.put(&mut out, &block.ins)?;
            match &block.term {
                Term::Goto(t) if Some(*t) == next => {}
                Term::Goto(t) => fixes.push((m.jump(&mut out), *t)),
                Term::Cond(test, yes, no) if Some(*yes) == next => fixes.push((m.cond(&mut out, test, true), *no)),
                Term::Cond(test, yes, no) => {
                    fixes.push((m.cond(&mut out, test, false), *yes));
                    if Some(*no) != next {
                        fixes.push((m.jump(&mut out), *no));
                    }
                }
                Term::Switch(l) => {
                    let list = m.switch(&mut out, l.len());
                    if list.len() != l.len() {
                        bail!("no switch here");
                    }

                    fixes.extend(list.into_iter().zip(l.iter().copied()));
                }
                Term::Stop => {}
                Term::Broken => bail!("some code can't be read"),
            }
        }

        for (f, t) in fixes {
            m.patch(&mut out, &f, spots[&t])?;
        }

        Ok((out, spots))
    }
}

fn push(out: &mut Vec<Ins>, i: Ins, known: &HashMap<u32, Val>, text: bool) {
    match &i.what {
        What::Nop => return,
        What::Get(v) => {
            if let Some(val) = known.get(v) {
                out.push(fresh(val.clone()));
                return;
            }
        }
        What::Pop if out.last().is_some_and(|l| light(l) || matches!(l.what, What::Dup | What::Get(_))) => {
            out.pop();
            return;
        }
        What::Dup if tail(out, 1).is_some() => {
            let again = out[out.len() - 1].clone();
            out.push(again);
            return;
        }
        What::Swap => {
            let n = out.len();
            if n >= 2 && light(&out[n - 1]) && light(&out[n - 2]) {
                out.swap(n - 1, n - 2);
                return;
            }

            if out.last().is_some_and(|l| l.what == What::Swap) {
                out.pop();
                return;
            }
        }
        What::One(op) => {
            if let Some(v) = tail(out, 1).and_then(|v| one(*op, v, text)) {
                out.pop();
                out.push(fresh(v));
                return;
            }
        }
        What::Two(op) => {
            let made = tail(out, 2).zip(tail(out, 1)).and_then(|(l, r)| two(*op, l, r));
            if let Some(v) = made {
                out.truncate(out.len() - 2);
                out.push(fresh(v));
                return;
            }
        }
        _ => {}
    }

    out.push(i);
}
