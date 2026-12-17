use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{Result, anyhow, bail};

use super::prologue::{self, Entry};

const END: u8 = 0x00;
const RETURN: u8 = 0x3e;
const THROW: u8 = 0x2a;
const JUMP: u8 = 0x99;
const IF: u8 = 0x9d;
const PUSH: u8 = 0x96;
const DEEPEST: usize = 64;
const MOST: usize = 400_000;

pub struct Op {
    pub code: u8,
    pub body: usize,
    pub next: usize,
}

pub struct Linker<'a> {
    pub file: &'a [u8],
    strayed: bool,
    texts: HashSet<Vec<u8>>,
    spent: usize,
}

struct Span {
    from: usize,
    to: usize,
    sealed: bool,
}

struct Layout {
    out: Vec<u8>,
    placed: HashMap<usize, usize>,
    fixes: Vec<(usize, usize)>,
    waiting: BTreeSet<usize>,
}

impl Layout {
    fn hop(&mut self, code: u8, to: usize) {
        self.out.extend([code, 2, 0, 0, 0]);
        self.fixes.push((self.out.len() - 2, to));
    }

    fn next_after(&mut self, at: usize) -> Option<usize> {
        let placed = &self.placed;
        self.waiting.retain(|w| !placed.contains_key(w));
        let pick = self.waiting.range(at..).next().or_else(|| self.waiting.first()).copied()?;

        self.waiting.take(&pick)
    }

    fn close(mut self, end: usize) -> Result<Vec<u8>> {
        let tail = self.out.len();
        for (at, to) in self.fixes {
            let home = match to == end {
                true => tail,
                false => *self.placed.get(&to).ok_or_else(|| anyhow!("a jump to nowhere"))?,
            };
            let far = i16::try_from(home as isize - (at + 2) as isize)?;
            self.out[at..at + 2].copy_from_slice(&far.to_le_bytes());
        }

        Ok(self.out)
    }
}

impl Linker<'_> {
    fn word(&self, at: usize) -> Result<usize> {
        self.file.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| anyhow!("cut short"))
    }

    pub fn op(&self, at: usize) -> Result<Op> {
        let code = *self.file.get(at).ok_or_else(|| anyhow!("cut short"))?;
        if code < 0x80 {
            return Ok(Op { code, body: at + 1, next: at + 1 });
        }

        let next = at + 3 + self.word(at + 1)?;
        if next > self.file.len() {
            bail!("cut short");
        }

        Ok(Op { code, body: at + 3, next })
    }

    pub fn target(&self, op: &Op) -> Result<usize> {
        let far = self.word(op.body)? as u16 as i16;

        op.next.checked_add_signed(far as isize).filter(|t| *t < self.file.len()).ok_or_else(|| anyhow!("a jump out of the file"))
    }

    fn sizes(&self, op: &Op) -> Result<Vec<(usize, usize)>> {
        let at = match op.code {
            0x9b | 0x8e => vec![op.next.checked_sub(2).filter(|p| *p >= op.body).ok_or_else(|| anyhow!("cut short"))?],
            0x94 => vec![op.body],
            0x8f => vec![op.body + 1, op.body + 3, op.body + 5],
            _ => Vec::new(),
        };

        at.into_iter().map(|p| Ok((p, self.word(p)?))).collect()
    }

    fn plain(&self, span: &Span) -> HashSet<usize> {
        let mut seen = HashSet::from([span.to]);
        let mut at = span.from;
        while at < span.to {
            seen.insert(at);
            at = match self.op(at) {
                Ok(o) if o.next <= span.to => o.next,
                _ => break,
            };
        }

        seen
    }

    fn copy(&mut self, l: &mut Layout, at: usize, op: &Op, depth: usize) -> Result<usize> {
        let base = l.out.len();
        l.out.extend(&self.file[at..op.next]);
        if op.code == PUSH {
            self.texts.extend(prologue::texts(&self.file[op.body..op.next]));
        }

        let mut from = op.next;
        for (p, size) in self.sizes(op)? {
            let sealed = !matches!(op.code, 0x9b | 0x8e);
            if from + size > self.file.len() {
                bail!("cut short");
            }

            let made = self.span(&Span { from, to: from + size, sealed }, None, depth + 1)?;
            let hole = base + p - at;
            l.out[hole..hole + 2].copy_from_slice(&u16::try_from(made.len())?.to_le_bytes());
            l.out.extend(made);
            from += size;
        }

        Ok(from)
    }

    fn aim(&mut self, span: &Span, known: &HashSet<usize>, op: &Op) -> Result<usize> {
        let to = self.target(op)?;
        let odd = !known.contains(&to);
        if odd && span.sealed && !(span.from..span.to).contains(&to) {
            bail!("a block that is jumped out of");
        }

        self.strayed |= odd;

        Ok(to)
    }

    fn run(&mut self, l: &mut Layout, span: &Span, known: &HashSet<usize>, start: usize, depth: usize) -> Result<usize> {
        let mut at = start;
        loop {
            if at == span.to || l.placed.contains_key(&at) {
                l.hop(JUMP, at);
                return Ok(at);
            }

            self.spent += 1;
            if self.spent > MOST {
                bail!("too much code");
            }

            l.placed.insert(at, l.out.len());
            let op = match self.op(at) {
                Ok(o) => o,
                Err(_) => {
                    l.hop(JUMP, span.to);
                    return Ok(at);
                }
            };
            match op.code {
                END => {
                    l.hop(JUMP, span.to);
                    return Ok(op.next);
                }
                RETURN | THROW => {
                    l.out.push(op.code);
                    return Ok(op.next);
                }
                JUMP => {
                    let to = self.aim(span, known, &op)?;
                    let between = to > at && l.waiting.range(op.next..to).any(|w| !l.placed.contains_key(w));
                    if between || to == span.to {
                        l.hop(JUMP, to);
                        l.waiting.extend(Some(to).filter(|t| *t != span.to));
                        return Ok(op.next);
                    }

                    at = to;
                }
                IF => {
                    let to = self.aim(span, known, &op)?;
                    l.hop(IF, to);
                    l.waiting.extend(Some(to).filter(|t| *t != span.to));
                    at = op.next;
                }
                0x8a | 0x8d if self.strayed => bail!("frame waits count their actions"),
                _ => at = self.copy(l, at, &op, depth)?,
            }
        }
    }

    fn span(&mut self, span: &Span, entry: Option<&Entry>, depth: usize) -> Result<Vec<u8>> {
        if depth > DEEPEST {
            bail!("nested too deep");
        }

        if span.from == span.to {
            return Ok(Vec::new());
        }

        let known = self.plain(span);
        let mut at = entry.map(|e| e.at).unwrap_or(span.from);
        let out = entry.map(|e| e.pool.clone()).unwrap_or_default();
        let mut l = Layout { out, placed: HashMap::new(), fixes: Vec::new(), waiting: BTreeSet::from([at]) };
        while let Some(start) = l.next_after(at) {
            at = self.run(&mut l, span, &known, start, depth)?;
        }

        l.close(span.to)
    }
}

pub fn relink(file: &[u8], from: usize, len: usize) -> Option<Vec<u8>> {
    let span = Span { from, to: from + len, sealed: false };
    let whole = |entry: Option<&Entry>| {
        let mut k = Linker { file, strayed: false, texts: HashSet::new(), spent: 0 };
        let made = k.span(&span, entry, 0);

        (k, made)
    };
    let (k, mut made) = whole(None);
    if !k.strayed {
        return None;
    }

    if let Some(e) = prologue::skip(&k, from, span.to) {
        let (k, short) = whole(Some(&e));
        if short.is_ok() && !e.vars.iter().any(|v| k.texts.contains(v)) {
            made = short;
        }
    }

    let mut out = made.ok()?;
    out.push(END);

    Some(out)
}
