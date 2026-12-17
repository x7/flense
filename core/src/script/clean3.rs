use std::collections::{BTreeMap, HashMap};

use anyhow::{Result, anyhow, bail};
use swf::avm2::types::{AbcFile, MethodBody, MethodFlags};

use super::avm2::{jumps, steps};
use super::clean::{Block, Fix, Graph, Ins, Machine, Math, One, Term, Test, Val, What, from_num};
use super::pcode3::{Cursor, intern, put_s24, put_u30};

struct Vm<'a> {
    file: &'a mut AbcFile,
}

fn flipped(code: u8) -> u8 {
    match code {
        0x0c => 0x15,
        0x0d => 0x16,
        0x0e => 0x17,
        0x0f => 0x18,
        0x11 => 0x12,
        0x12 => 0x11,
        0x13 => 0x14,
        0x14 => 0x13,
        0x15 => 0x0c,
        0x16 => 0x0d,
        0x17 => 0x0e,
        0x18 => 0x0f,
        0x19 => 0x1a,
        _ => 0x19,
    }
}

impl Machine for Vm<'_> {
    fn text_truth(&self) -> bool {
        true
    }

    fn put(&mut self, out: &mut Vec<u8>, list: &[Ins]) -> Result<()> {
        for i in list {
            if !i.raw.is_empty() {
                out.extend(&i.raw);
                continue;
            }

            match &i.what {
                What::Const(v) => self.constant(out, v)?,
                What::Set(v @ 0..=3) => out.push(0xd4 + *v as u8),
                What::Set(v) => {
                    out.push(0x63);
                    put_u30(out, *v);
                }
                What::Touch(_) => {}
                other => bail!("can't write {other:?}"),
            }
        }

        Ok(())
    }

    fn mark(&self, out: &mut Vec<u8>) {
        out.push(0x09);
    }

    fn jump(&self, out: &mut Vec<u8>) -> Fix {
        out.extend([0x10, 0, 0, 0]);

        Fix { at: out.len() - 3, base: out.len() }
    }

    fn cond(&self, out: &mut Vec<u8>, test: &Test, flip: bool) -> Fix {
        let code = match flip {
            true => flipped(test.code),
            false => test.code,
        };
        out.extend([code, 0, 0, 0]);

        Fix { at: out.len() - 3, base: out.len() }
    }

    fn switch(&self, out: &mut Vec<u8>, n: usize) -> Vec<Fix> {
        let base = out.len();
        out.extend([0x1b, 0, 0, 0]);
        put_u30(out, n.saturating_sub(2) as u32);
        let mut list = vec![Fix { at: base + 1, base }];
        for _ in 1..n {
            list.push(Fix { at: out.len(), base });
            out.extend([0; 3]);
        }

        list
    }

    fn patch(&self, out: &mut [u8], f: &Fix, to: usize) -> Result<()> {
        put_s24(out, f.at, to as i32 - f.base as i32);

        Ok(())
    }
}

impl Vm<'_> {
    fn constant(&mut self, out: &mut Vec<u8>, v: &Val) -> Result<()> {
        match v {
            Val::Undefined => out.push(0x21),
            Val::Null => out.push(0x20),
            Val::Bool(b) => out.push(match b {
                true => 0x26,
                false => 0x27,
            }),
            Val::Int(i @ -128..=127) => out.extend([0x24, *i as i8 as u8]),
            Val::Int(i) => {
                let at = intern(&mut self.file.constant_pool.ints, *i);
                out.push(0x2d);
                put_u30(out, at);
            }
            Val::Num(n) if n.is_nan() => out.push(0x28),
            Val::Num(n) => {
                let pool = &mut self.file.constant_pool.doubles;
                let at = pool.iter().position(|d| d.to_bits() == n.to_bits()).unwrap_or_else(|| {
                    pool.push(*n);

                    pool.len() - 1
                });
                out.push(0x2f);
                put_u30(out, at as u32 + 1);
            }
            Val::Str(_) => bail!("text is never made here"),
        }

        Ok(())
    }

    fn read(&self, code: &[u8]) -> Result<What> {
        let mut c = Cursor { data: code, pos: 1 };
        let pool = &self.file.constant_pool;
        let mut index = || c.u30().ok_or_else(|| anyhow!("cut short"));
        let what = match code[0] {
            0x02 | 0x09 => What::Nop,
            0x20 => What::Const(Val::Null),
            0x21 => What::Const(Val::Undefined),
            0x24 => What::Const(Val::Int(code[1] as i8 as i32)),
            0x25 => What::Const(Val::Int(index()? as i16 as i32)),
            0x26 => What::Const(Val::Bool(true)),
            0x27 => What::Const(Val::Bool(false)),
            0x28 => What::Const(Val::Num(f64::NAN)),
            0x29 => What::Pop,
            0x2a => What::Dup,
            0x2b => What::Swap,
            0x2c => {
                let at = index()? as usize;

                pool.strings.get(at.wrapping_sub(1)).map(|s| What::Const(Val::Str(s.clone()))).unwrap_or(What::Value)
            }
            0x2d => {
                let at = index()? as usize;

                pool.ints.get(at.wrapping_sub(1)).map(|v| What::Const(Val::Int(*v))).unwrap_or(What::Value)
            }
            0x2f => {
                let at = index()? as usize;

                pool.doubles.get(at.wrapping_sub(1)).map(|v| What::Const(from_num(*v))).unwrap_or(What::Value)
            }
            0x2e => What::Value,
            0x62 => What::Get(index()?),
            0x63 => What::Set(index()?),
            c @ 0xd0..=0xd3 => What::Get(c as u32 - 0xd0),
            c @ 0xd4..=0xd7 => What::Set(c as u32 - 0xd4),
            0x08 | 0x92 | 0x94 | 0xc2 | 0xc3 => What::Touch(index()?),
            0x73 | 0x83 => What::One(One::ToInt),
            0x75 | 0x84 => What::One(One::ToNum),
            0x76 | 0x81 => What::One(One::ToBool),
            0x90 => What::One(One::Neg),
            0x91 => What::One(One::Inc),
            0x93 => What::One(One::Dec),
            0x96 => What::One(One::Not),
            0x97 => What::One(One::BitNot),
            0xa0 => What::Two(Math::Add),
            0xa1 => What::Two(Math::Sub),
            0xa2 => What::Two(Math::Mul),
            0xa3 => What::Two(Math::Div),
            0xa4 => What::Two(Math::Mod),
            0xa5 => What::Two(Math::Shl),
            0xa6 => What::Two(Math::Shr),
            0xa7 => What::Two(Math::Ushr),
            0xa8 => What::Two(Math::And),
            0xa9 => What::Two(Math::Or),
            0xaa => What::Two(Math::Xor),
            0xab => What::Two(Math::Same),
            0xac => What::Two(Math::Strict),
            0xad => What::Two(Math::Less),
            0xae => What::Two(Math::LessEq),
            0xaf => What::Two(Math::More),
            0xb0 => What::Two(Math::MoreEq),
            _ => What::Raw,
        };

        Ok(what)
    }
}

fn test_of(code: u8) -> Option<Test> {
    let (by, sense) = match code {
        0x0c => (Some(Math::Less), false),
        0x0d => (Some(Math::LessEq), false),
        0x0e => (Some(Math::More), false),
        0x0f => (Some(Math::MoreEq), false),
        0x11 => (None, true),
        0x12 => (None, false),
        0x13 => (Some(Math::Same), true),
        0x14 => (Some(Math::Same), false),
        0x15 => (Some(Math::Less), true),
        0x16 => (Some(Math::LessEq), true),
        0x17 => (Some(Math::More), true),
        0x18 => (Some(Math::MoreEq), true),
        0x19 => (Some(Math::Strict), true),
        0x1a => (Some(Math::Strict), false),
        _ => return None,
    };

    Some(Test { by, sense, code })
}

fn touched(file: &AbcFile, body: &MethodBody) -> u32 {
    let m = &file.methods[body.method.as_u30() as usize];

    1 + m.params.len() as u32 + m.flags.intersects(MethodFlags::NEED_REST | MethodFlags::NEED_ARGUMENTS) as u32
}

pub fn body(file: &mut AbcFile, slot: usize) -> Result<bool> {
    let old = file.method_bodies[slot].clone();
    let code = steps(&old);
    if code.is_empty() {
        return Ok(false);
    }

    let len = old.code.len();
    let mut covered = 0;
    let mut odd = false;
    for s in code.values() {
        odd |= s.at < covered;
        covered = s.next.max(covered);
    }

    let mut starts: Vec<usize> = vec![0];
    for s in code.values() {
        let to = jumps(s);
        if !to.is_empty() {
            starts.push(s.next);
        }

        odd |= to.iter().any(|t| !code.contains_key(t));
        starts.extend(to);
    }

    let marks: Vec<usize> = old.exceptions.iter().flat_map(|e| [e.from_offset as usize, e.to_offset as usize, e.target_offset as usize]).collect();
    starts.extend(&marks);
    starts.sort_unstable();
    starts.dedup();
    starts.retain(|s| code.contains_key(s));
    let ids: HashMap<usize, usize> = starts.iter().enumerate().map(|(i, s)| (*s, i)).collect();
    let mut zones: BTreeMap<Vec<bool>, usize> = BTreeMap::from([(vec![false; old.exceptions.len()], 0)]);
    let lost = starts.len();
    let mut vm = Vm { file };
    let mut blocks = Vec::new();
    for (n, start) in starts.iter().enumerate() {
        let inside: Vec<bool> = old.exceptions.iter().map(|e| (e.from_offset as usize..e.to_offset as usize).contains(start)).collect();
        let fresh = zones.len();
        let zone = *zones.entry(inside).or_insert(fresh);
        let mut b = Block { home: (*start, 0), zone, ins: Vec::new(), term: Term::Stop };
        let end = starts.get(n + 1).copied().unwrap_or(len);
        for s in code.range(*start..end).map(|(_, s)| s) {
            let raw = &old.code[s.at..s.next];
            let to = jumps(s);
            let go = |t: usize| ids.get(&t).copied().unwrap_or(lost);
            b.term = match raw[0] {
                0x10 => Term::Goto(go(to[0])),
                0x1b => Term::Switch(to.iter().map(|t| go(*t)).collect()),
                0x03 | 0x47 | 0x48 => {
                    b.ins.push(Ins { what: What::Raw, raw: raw.to_vec() });

                    Term::Stop
                }
                op => match test_of(op) {
                    Some(t) => Term::Cond(t, go(to[0]), go(s.next)),
                    None => {
                        let multi = op == 0x32;
                        let what = vm.read(raw)?;
                        b.ins.push(Ins { what, raw: raw.to_vec() });
                        if multi {
                            b.ins.extend(hasnext(raw));
                        }

                        match code.contains_key(&s.next) {
                            true => Term::Goto(ids.get(&s.next).copied().unwrap_or(usize::MAX)),
                            false => Term::Goto(lost),
                        }
                    }
                },
            };
            let ends = !matches!(b.term, Term::Goto(usize::MAX));
            if ends {
                break;
            }
        }

        blocks.push(b);
    }

    blocks.push(Block { home: (usize::MAX, 0), zone: 0, ins: Vec::new(), term: Term::Broken });
    if blocks.iter().any(|b| matches!(b.term, Term::Goto(usize::MAX))) {
        bail!("a block that never ends");
    }

    let keep = old.exceptions.iter().filter_map(|e| ids.get(&(e.target_offset as usize)).copied()).collect();
    let mut g = Graph::new(blocks, keep, odd);
    let params = touched(vm.file, &old);
    if !g.simplify(&mut vm, Some(params), &|_| true) {
        return Ok(false);
    }

    let (code, spots) = g.emit(&mut vm)?;
    let mut order: Vec<(usize, usize)> = spots.iter().map(|(b, at)| (g.blocks[*b].home.0, *at)).collect();
    order.sort_unstable();
    let moved = |at: u32| order.iter().find(|(home, _)| *home >= at as usize).map(|(_, to)| *to).unwrap_or(code.len()) as u32;
    let mut new = old.clone();
    for (e, o) in new.exceptions.iter_mut().zip(&old.exceptions) {
        (e.from_offset, e.to_offset) = (moved(o.from_offset), moved(o.to_offset));
        e.target_offset = ids.get(&(o.target_offset as usize)).and_then(|b| spots.get(b)).copied().ok_or_else(|| anyhow!("a lost catch"))? as u32;
    }

    new.code = code;
    vm.file.method_bodies[slot] = new;

    Ok(true)
}

fn hasnext(raw: &[u8]) -> Vec<Ins> {
    let mut c = Cursor { data: raw, pos: 1 };

    [c.u30(), c.u30()].into_iter().flatten().map(|v| Ins { what: What::Touch(v), raw: Vec::new() }).collect()
}
