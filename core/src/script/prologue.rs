use std::collections::HashMap;

use super::clean2::is_junk;
use super::relink::Linker;

const STEPS: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
enum Val {
    Text(Vec<u8>),
    Num(f64),
    Bool(bool),
}

impl Val {
    fn truth(&self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(*b),
            Val::Num(n) => Some(*n != 0.0),
            Val::Text(_) => None,
        }
    }

    fn num(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Entry {
    pub at: usize,
    pub pool: Vec<u8>,
    pub vars: Vec<Vec<u8>>,
}

#[derive(Default)]
struct Sim {
    stack: Vec<Val>,
    vars: HashMap<Vec<u8>, Val>,
    words: Vec<Vec<u8>>,
    pool: Vec<u8>,
    choices: usize,
}

fn cut<'a>(data: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = data.split_at_checked(n)?;
    *data = rest;

    Some(head)
}

fn text(data: &mut &[u8]) -> Option<Vec<u8>> {
    let len = data.iter().position(|b| *b == 0)?;

    cut(data, len + 1).map(|t| t[..len].to_vec())
}

pub fn texts(mut data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(kind) = cut(&mut data, 1) {
        let size = match kind[0] {
            0 => {
                out.extend(text(&mut data));
                continue;
            }
            1 | 7 => 4,
            4 | 5 | 8 => 1,
            6 => 8,
            9 => 2,
            _ => 0,
        };
        if cut(&mut data, size).is_none() {
            break;
        }
    }

    out
}

impl Sim {
    fn push(&mut self, mut data: &[u8]) -> Option<()> {
        while !data.is_empty() {
            let kind = cut(&mut data, 1)?[0];
            let v = match kind {
                0 => Val::Text(text(&mut data)?),
                5 => Val::Bool(cut(&mut data, 1)?[0] != 0),
                6 => {
                    let b = cut(&mut data, 8)?;
                    Val::Num(f64::from_le_bytes([b[4], b[5], b[6], b[7], b[0], b[1], b[2], b[3]]))
                }
                7 => Val::Num(i32::from_le_bytes(cut(&mut data, 4)?.try_into().ok()?) as f64),
                8 => Val::Text(self.words.get(cut(&mut data, 1)?[0] as usize)?.clone()),
                _ => return None,
            };
            self.stack.push(v);
        }

        Some(())
    }

    fn table(&mut self, whole: &[u8]) -> Option<()> {
        let mut data = whole.get(5..)?;
        let count = u16::from_le_bytes([whole[3], whole[4]]);
        self.words = (0..count).map(|_| text(&mut data)).collect::<Option<_>>()?;
        self.pool = whole.to_vec();

        Some(())
    }

    fn set(&mut self) -> Option<()> {
        let v = self.stack.pop()?;
        match self.stack.pop()? {
            Val::Text(n) if is_junk(&n) => drop(self.vars.insert(n, v)),
            _ => return None,
        }

        Some(())
    }

    fn get(&mut self) -> Option<()> {
        let v = match self.stack.pop()? {
            Val::Text(n) => self.vars.get(&n)?.clone(),
            _ => return None,
        };
        self.stack.push(v);

        Some(())
    }

    fn math(&mut self, code: u8) -> Option<()> {
        let r = self.stack.pop()?.num()?;
        let l = self.stack.pop()?.num()?;
        self.stack.push(match code {
            0x0a | 0x47 => Val::Num(l + r),
            0x0b => Val::Num(l - r),
            0x0c => Val::Num(l * r),
            0x0f | 0x48 => Val::Bool(l < r),
            _ => Val::Bool(l == r),
        });

        Some(())
    }

    fn step(&mut self, k: &Linker, at: usize) -> Option<usize> {
        let op = k.op(at).ok()?;
        match op.code {
            0x96 => self.push(&k.file[op.body..op.next])?,
            0x88 => self.table(&k.file[at..op.next])?,
            0x1c => self.get()?,
            0x1d | 0x3c => self.set()?,
            0x0a | 0x0b | 0x0c | 0x0e | 0x0f | 0x47 | 0x48 | 0x49 => self.math(op.code)?,
            0x12 => {
                let v = self.stack.pop()?.truth()?;
                self.stack.push(Val::Bool(!v));
            }
            0x17 => drop(self.stack.pop()?),
            0x99 => return k.target(&op).ok(),
            0x9d => {
                self.choices += 1;
                if self.stack.pop()?.truth()? {
                    return k.target(&op).ok();
                }
            }
            _ => return None,
        }

        Some(op.next)
    }
}

pub fn skip(k: &Linker, from: usize, end: usize) -> Option<Entry> {
    let mut sim = Sim::default();
    let mut at = from;
    let mut best = None;
    for _ in 0..STEPS {
        if sim.stack.is_empty() && sim.choices > 0 {
            best = Some(Entry { at, pool: sim.pool.clone(), vars: sim.vars.keys().cloned().collect() });
        }

        if at == end {
            break;
        }

        match sim.step(k, at) {
            Some(next) => at = next,
            None => return best,
        }
    }

    best.filter(|b| b.at == end)
}
