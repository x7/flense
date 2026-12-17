use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Result, anyhow, bail};

use super::clean::{Block, Fix, Graph, Ins, Machine, Math, One, Term, Test, Val, What};
use super::print::is_ident;

const JUMP: u8 = 0x99;
const IF: u8 = 0x9d;
const PUSH: u8 = 0x96;
const POOL: u8 = 0x88;
const FUNCTION: u8 = 0x9b;
const FUNCTION2: u8 = 0x8e;
const WITH: u8 = 0x94;
const TRY: u8 = 0x8f;
const GET: u8 = 0x1c;
const SET: u8 = 0x1d;
const LOCAL: u8 = 0x3c;

#[derive(Default, Clone)]
pub struct Facts {
    sets: HashMap<Vec<u8>, Vec<Val>>,
    loose: HashSet<Vec<u8>>,
    reads: HashSet<Vec<u8>>,
}

impl Facts {
    fn fixed(&self, name: &[u8]) -> Option<&Val> {
        match self.sets.get(name).map(Vec::as_slice) {
            Some([one]) if !self.loose.contains(name) => Some(one),
            _ => None,
        }
    }

    fn unused(&self, name: &[u8]) -> bool {
        !self.loose.contains(name) && !self.reads.contains(name)
    }

    pub fn join(&mut self, more: Facts) {
        self.loose.extend(more.loose);
        self.reads.extend(more.reads);
        for (name, vals) in more.sets {
            let all = self.sets.entry(name).or_default();
            for v in vals {
                if !all.contains(&v) {
                    all.push(v);
                }
            }
        }
    }

    pub fn empty(&self) -> bool {
        self.sets.is_empty()
    }
}

pub struct Cleaner<'a> {
    pub version: u8,
    pub known: Option<&'a Facts>,
    pub facts: Facts,
    pub solved: usize,
    pool: Vec<Vec<u8>>,
    depth: usize,
}

struct Act {
    next: usize,
    list: Vec<Ins>,
    end: End,
}

enum End {
    Flow,
    Jump(usize),
    If(usize),
    Stop,
    Broken,
}

struct Vm {
    names: Vec<Vec<u8>>,
    version: u8,
}

pub fn is_junk(name: &[u8]) -> bool {
    let text = String::from_utf8_lossy(name);

    !name.is_empty() && !is_ident(&text) && !text.contains(['.', ':', '/', ' ']) && text.parse::<f64>().is_err()
}

fn word(data: &[u8], at: usize) -> Result<usize> {
    data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| anyhow!("cut short"))
}

fn text(data: &[u8], at: &mut usize) -> Result<Vec<u8>> {
    let rest = data.get(*at..).ok_or_else(|| anyhow!("cut short"))?;
    let len = rest.iter().position(|b| *b == 0).ok_or_else(|| anyhow!("cut short"))?;
    *at += len + 1;

    Ok(rest[..len].to_vec())
}

fn encode(v: &Val, out: &mut Vec<u8>) {
    match v {
        Val::Undefined => out.push(3),
        Val::Null => out.push(2),
        Val::Bool(b) => out.extend([5, *b as u8]),
        Val::Int(i) => {
            out.push(7);
            out.extend(i.to_le_bytes());
        }
        Val::Num(n) => {
            let bits = n.to_bits();
            out.push(6);
            out.extend(((bits >> 32) as u32).to_le_bytes());
            out.extend((bits as u32).to_le_bytes());
        }
        Val::Str(s) => {
            out.push(0);
            out.extend(s);
            out.push(0);
        }
    }
}

impl Vm {
    fn var(&mut self, name: &[u8]) -> u32 {
        let at = self.names.iter().position(|n| n == name).unwrap_or_else(|| {
            self.names.push(name.to_vec());

            self.names.len() - 1
        });

        at as u32
    }
}

fn flush(out: &mut Vec<u8>, buf: &mut Vec<u8>) -> Result<()> {
    if !buf.is_empty() {
        out.push(PUSH);
        out.extend(u16::try_from(buf.len())?.to_le_bytes());
        out.append(buf);
    }

    Ok(())
}

impl Machine for Vm {
    fn text_truth(&self) -> bool {
        self.version >= 7
    }

    fn shape(&mut self, out: &mut Vec<Ins>, next: &Ins) -> bool {
        let op = match (&next.what, next.raw.as_slice()) {
            (What::Raw, [op]) => *op,
            _ => return false,
        };
        let name = |back: usize| match out.len().checked_sub(back).and_then(|i| out.get(i)).map(|i| &i.what) {
            Some(What::Const(Val::Str(s))) if is_junk(s) => Some(s.clone()),
            _ => None,
        };
        if op == GET
            && let Some(n) = name(1)
        {
            let v = self.var(&n);
            out.pop();
            out.push(Ins { what: What::Get(v), raw: Vec::new() });
            return true;
        }

        let set = matches!(op, SET | LOCAL) && matches!(out.last(), Some(Ins { what: What::Const(_), .. }));
        if set && let Some(n) = name(2) {
            let v = self.var(&n);
            out.remove(out.len() - 2);
            out.push(Ins { what: What::Set(v), raw: vec![op] });
            return true;
        }

        false
    }

    fn put(&mut self, out: &mut Vec<u8>, list: &[Ins]) -> Result<()> {
        let mut buf = Vec::new();
        for (n, i) in list.iter().enumerate() {
            let paired = matches!(list.get(n + 1), Some(Ins { what: What::Set(_), .. }));
            match &i.what {
                What::Const(v) => {
                    if let Some(Ins { what: What::Set(k), .. }) = list.get(n + 1) {
                        encode(&Val::Str(self.names[*k as usize].clone()), &mut buf);
                    }

                    match i.raw.is_empty() {
                        true => encode(v, &mut buf),
                        false => buf.extend(&i.raw),
                    }
                }
                What::Value => buf.extend(&i.raw),
                What::Get(k) => {
                    encode(&Val::Str(self.names[*k as usize].clone()), &mut buf);
                    flush(out, &mut buf)?;
                    out.push(GET);
                }
                What::Set(_) => {
                    flush(out, &mut buf)?;
                    out.push(i.raw.first().copied().unwrap_or(SET));
                }
                _ => {
                    flush(out, &mut buf)?;
                    out.extend(&i.raw);
                }
            }

            if buf.len() > 60_000 && !paired {
                flush(out, &mut buf)?;
            }
        }

        flush(out, &mut buf)
    }

    fn jump(&self, out: &mut Vec<u8>) -> Fix {
        out.extend([JUMP, 2, 0, 0, 0]);

        Fix { at: out.len() - 2, base: out.len() }
    }

    fn cond(&self, out: &mut Vec<u8>, _: &Test, flip: bool) -> Fix {
        if flip {
            out.push(0x12);
        }

        out.extend([IF, 2, 0, 0, 0]);

        Fix { at: out.len() - 2, base: out.len() }
    }

    fn patch(&self, out: &mut [u8], f: &Fix, to: usize) -> Result<()> {
        let rel = i16::try_from(to as isize - f.base as isize)?;
        out[f.at..f.at + 2].copy_from_slice(&rel.to_le_bytes());

        Ok(())
    }
}

fn simple(op: u8, version: u8) -> What {
    let modern = version >= 5;
    match op {
        0x0b => What::Two(Math::Sub),
        0x0c => What::Two(Math::Mul),
        0x3f => What::Two(Math::Mod),
        0x0f | 0x48 if modern => What::Two(Math::Less),
        0x0e | 0x49 if modern => What::Two(Math::Same),
        0x10 if modern => What::Two(Math::BothTrue),
        0x11 if modern => What::Two(Math::AnyTrue),
        0x12 if modern => What::One(One::Not),
        0x0a | 0x47 => What::Two(Math::Add),
        0x0d if modern => What::Two(Math::Div),
        0x60 => What::Two(Math::And),
        0x61 => What::Two(Math::Or),
        0x62 => What::Two(Math::Xor),
        0x63 => What::Two(Math::Shl),
        0x64 => What::Two(Math::Shr),
        0x65 => What::Two(Math::Ushr),
        0x66 => What::Two(Math::Strict),
        0x67 => What::Two(Math::More),
        0x18 => What::One(One::ToInt),
        0x4a => What::One(One::ToNum),
        0x50 => What::One(One::Inc),
        0x51 => What::One(One::Dec),
        0x17 => What::Pop,
        0x4c => What::Dup,
        0x4d => What::Swap,
        _ => What::Raw,
    }
}

impl<'a> Cleaner<'a> {
    pub fn new(version: u8, known: Option<&'a Facts>) -> Cleaner<'a> {
        Cleaner { version, known, facts: Facts::default(), solved: 0, pool: Vec::new(), depth: 0 }
    }

    pub fn run(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        self.block(data, &HashSet::new())
    }

    fn pushes(&self, body: &[u8], out: &mut Vec<Ins>) -> Result<()> {
        let mut at = 0;
        while at < body.len() {
            let from = at;
            at += 1;
            let wide = |n: usize| body.get(from + 1..from + 1 + n).ok_or_else(|| anyhow!("cut short"));
            let what = match body[from] {
                0 => What::Const(Val::Str(text(body, &mut at)?)),
                1 => {
                    let b = wide(4)?;
                    at += 4;

                    What::Const(super::clean::from_num(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64))
                }
                2 => What::Const(Val::Null),
                3 => What::Const(Val::Undefined),
                4 => {
                    at += 1;

                    What::Value
                }
                5 => {
                    at += 1;

                    What::Const(Val::Bool(wide(1)?[0] != 0))
                }
                6 => {
                    let b = wide(8)?;
                    at += 8;

                    What::Const(super::clean::from_num(f64::from_le_bytes([b[4], b[5], b[6], b[7], b[0], b[1], b[2], b[3]])))
                }
                7 => {
                    let b = wide(4)?;
                    at += 4;

                    What::Const(Val::Int(i32::from_le_bytes([b[0], b[1], b[2], b[3]])))
                }
                k @ (8 | 9) => {
                    let n = k as usize - 7;
                    let i = wide(n)?.iter().rev().fold(0, |a, b| a << 8 | *b as usize);
                    at += n;

                    self.pool.get(i).cloned().map(|s| What::Const(Val::Str(s))).unwrap_or(What::Value)
                }
                k => bail!("unknown push {k}"),
            };
            out.push(Ins { what, raw: body.get(from..at).ok_or_else(|| anyhow!("cut short"))?.to_vec() });
        }

        Ok(())
    }

    fn inner(&mut self, data: &[u8], start: usize, size: usize, set: &HashSet<Vec<u8>>) -> Result<Vec<u8>> {
        let body = data.get(start..start + size).ok_or_else(|| anyhow!("cut short"))?;
        let pool = self.pool.clone();
        self.depth += 1;
        let made = match self.depth > 64 {
            true => Err(anyhow!("nested too deep")),
            false => self.block(body, set),
        };
        self.depth -= 1;
        self.pool = pool;

        made
    }

    fn act(&mut self, data: &[u8], at: usize, set: &HashSet<Vec<u8>>) -> Result<Act> {
        let op = data[at];
        if op < 0x80 {
            let what = simple(op, self.version);
            let end = match op {
                0 | 0x3e | 0x2a => End::Stop,
                _ => End::Flow,
            };

            return Ok(Act { next: at + 1, list: vec![Ins { what, raw: vec![op] }], end });
        }

        let len = word(data, at + 1)?;
        let start = at + 3;
        let next = start + len;
        let body = data.get(start..next).ok_or_else(|| anyhow!("cut short"))?;
        let raw = |v: Vec<u8>| vec![Ins { what: What::Raw, raw: v }];
        let whole = data[at..next].to_vec();
        let far = |rel: usize| next.wrapping_add_signed(rel as u16 as i16 as isize).min(data.len());
        match op {
            JUMP => Ok(Act { next, list: Vec::new(), end: End::Jump(far(word(body, 0)?)) }),
            IF => Ok(Act { next, list: Vec::new(), end: End::If(far(word(body, 0)?)) }),
            0x8a | 0x8d => bail!("frame waits count their actions"),
            PUSH => {
                let mut list = Vec::new();
                self.pushes(body, &mut list)?;

                Ok(Act { next, list, end: End::Flow })
            }
            POOL => {
                let mut p = 2;
                let new = (0..word(body, 0)?).map(|_| text(body, &mut p)).collect::<Result<Vec<_>>>()?;
                if !self.pool.is_empty() && self.pool != new && self.depth == 0 {
                    bail!("several constant pools");
                }

                self.pool = new;

                Ok(Act { next, list: raw(whole), end: End::Flow })
            }
            FUNCTION | FUNCTION2 => {
                let size = word(body, len.checked_sub(2).ok_or_else(|| anyhow!("cut short"))?)?;
                let made = self.inner(data, next, size, set)?;
                let mut out = data[at..next - 2].to_vec();
                out.extend(u16::try_from(made.len())?.to_le_bytes());
                out.extend(made);

                Ok(Act { next: next + size, list: raw(out), end: End::Flow })
            }
            WITH => {
                let size = word(body, 0)?;
                let made = self.sealed(data, next, size, set)?;
                let mut out = data[at..start].to_vec();
                out.extend(u16::try_from(made.len())?.to_le_bytes());
                out.extend(made);

                Ok(Act { next: next + size, list: raw(out), end: End::Flow })
            }
            TRY => {
                let mut out = whole;
                let mut at = next;
                for i in 0..3 {
                    let size = word(body, 1 + i * 2)?;
                    let made = self.sealed(data, at, size, set)?;
                    out[4 + i * 2..6 + i * 2].copy_from_slice(&u16::try_from(made.len())?.to_le_bytes());
                    out.extend(made);
                    at += size;
                }

                Ok(Act { next: at, list: raw(out), end: End::Flow })
            }
            _ => Ok(Act { next, list: raw(whole), end: End::Flow }),
        }
    }

    fn sealed(&mut self, data: &[u8], start: usize, size: usize, set: &HashSet<Vec<u8>>) -> Result<Vec<u8>> {
        let body = data.get(start..start + size).ok_or_else(|| anyhow!("cut short"))?;
        let mut at = 0;
        while at < body.len() {
            let op = body[at];
            if matches!(op, 0x3e | 0x2a) {
                bail!("a block that leaves its function");
            }

            let len = match op < 0x80 {
                true => 0,
                false => 2 + word(body, at + 1)?,
            };
            if matches!(op, JUMP | IF) {
                let to = (at + 1 + len).wrapping_add_signed(word(body, at + 3)? as u16 as i16 as isize);
                if to > body.len() {
                    bail!("a block that is jumped out of");
                }
            }

            let more = match op {
                FUNCTION | FUNCTION2 => word(body, at + len - 1)?,
                _ => 0,
            };
            at += 1 + len + more;
        }

        self.inner(data, start, size, set)
    }

    fn block(&mut self, data: &[u8], outer: &HashSet<Vec<u8>>) -> Result<Vec<u8>> {
        let mut acts: BTreeMap<usize, Act> = BTreeMap::new();
        let mut todo = vec![0];
        let mut starts = BTreeSet::from([0]);
        while let Some(mut at) = todo.pop() {
            while at < data.len() && !acts.contains_key(&at) {
                let a = match self.act(data, at, outer) {
                    Ok(a) if a.next <= data.len() => a,
                    _ => Act { next: at + 1, list: Vec::new(), end: End::Broken },
                };
                let next = a.next;

                let stop = !matches!(a.end, End::Flow | End::If(_));
                if let End::Jump(t) | End::If(t) = a.end {
                    todo.push(t);
                    starts.insert(t);
                    starts.insert(next);
                }

                acts.insert(at, a);
                if stop {
                    break;
                }

                at = next;
            }
        }

        let mut covered = 0;
        let mut odd = false;
        for (at, a) in &acts {
            odd |= *at < covered;
            odd |= matches!(a.end, End::Broken);
            covered = a.next.max(covered);
        }

        let mut vm = Vm { names: Vec::new(), version: self.version };
        let mut g = build(&acts, &starts, data.len(), odd);
        let before: usize = g.blocks.iter().map(|b| b.ins.len()).sum();
        let mut set = outer.clone();
        if before > 0 {
            g.simplify(&mut vm, None, &|_| false);
        }

        self.learn(&g, &vm, &mut set);
        if let Some(f) = self.known {
            for (i, n) in vm.names.iter().enumerate().filter(|(_, n)| set.contains(*n)) {
                g.known.extend(f.fixed(n).map(|v| (i as u32, v.clone())));
            }

            let names = vm.names.clone();
            g.simplify(&mut vm, None, &|v| names.get(v as usize).is_some_and(|n| f.unused(n)));
        }

        let drops = self.known.is_some_and(|f| vm.names.iter().any(|n| f.unused(n)));
        self.solved += g.solved + odd as usize + drops as usize;
        let (mut out, _) = g.emit(&mut vm)?;
        if self.depth == 0 && out.last() != Some(&0) && data.last() == Some(&0) {
            out.push(0);
        }

        Ok(out)
    }

    fn learn(&mut self, g: &Graph, vm: &Vm, set: &mut HashSet<Vec<u8>>) {
        for b in g.live() {
            let list = &g.blocks[b].ins;
            for (n, i) in list.iter().enumerate() {
                match &i.what {
                    What::Const(Val::Str(s)) if is_junk(s) => drop(self.facts.loose.insert(s.clone())),
                    What::Get(v) => drop(self.facts.reads.insert(vm.names[*v as usize].clone())),
                    What::Set(v) => {
                        let name = &vm.names[*v as usize];
                        if b == 0 {
                            set.insert(name.clone());
                        }

                        let all = self.facts.sets.entry(name.clone()).or_default();
                        if let Some(Ins { what: What::Const(c), .. }) = n.checked_sub(1).map(|p| &list[p])
                            && !all.contains(c)
                        {
                            all.push(c.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn build(acts: &BTreeMap<usize, Act>, starts: &BTreeSet<usize>, len: usize, odd: bool) -> Graph {
    let heads: BTreeSet<usize> = starts.iter().copied().filter(|s| acts.contains_key(s)).collect();
    let ids: HashMap<usize, usize> = heads.iter().enumerate().map(|(i, s)| (*s, i)).collect();
    let exit = heads.len();
    let id = |at: usize| ids.get(&at).copied().unwrap_or(exit);
    let mut blocks = Vec::new();
    for s in &heads {
        let mut b = Block { home: (*s, 0), zone: 0, ins: Vec::new(), term: Term::Goto(exit) };
        let mut at = *s;
        while let Some(a) = acts.get(&at) {
            b.ins.extend(a.list.iter().cloned());
            at = a.next;
            let test = Test { by: None, sense: true, code: IF };
            b.term = match a.end {
                End::Flow => Term::Goto(id(at)),
                End::Jump(t) => Term::Goto(id(t)),
                End::If(t) => Term::Cond(test, id(t), id(at)),
                End::Stop => Term::Stop,
                End::Broken => Term::Broken,
            };
            if !matches!(a.end, End::Flow) || heads.contains(&at) {
                break;
            }
        }

        blocks.push(b);
    }

    blocks.push(Block { home: (usize::MAX, len), zone: 0, ins: Vec::new(), term: Term::Stop });

    Graph::new(blocks, Vec::new(), odd)
}
