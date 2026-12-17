use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

use anyhow::{Result, anyhow, bail};
use swf::{Encoding, SwfStr};

use super::pcode3::read_text;
use super::print::quote;

const NAMES: &[(u8, &str)] = &[
    (0x00, "End"), (0x04, "NextFrame"), (0x05, "PreviousFrame"), (0x06, "Play"), (0x07, "Stop"), (0x08, "ToggleQuality"), (0x09, "StopSounds"), (0x0a, "Add"), (0x0b, "Subtract"), (0x0c, "Multiply"),
    (0x0d, "Divide"), (0x0e, "Equals"), (0x0f, "Less"), (0x10, "And"), (0x11, "Or"), (0x12, "Not"), (0x13, "StringEquals"), (0x14, "StringLength"), (0x15, "StringExtract"), (0x17, "Pop"),
    (0x18, "ToInteger"), (0x1c, "GetVariable"), (0x1d, "SetVariable"), (0x20, "SetTarget2"), (0x21, "StringAdd"), (0x22, "GetProperty"), (0x23, "SetProperty"), (0x24, "CloneSprite"),
    (0x25, "RemoveSprite"), (0x26, "Trace"), (0x27, "StartDrag"), (0x28, "EndDrag"), (0x29, "StringLess"), (0x2a, "Throw"), (0x2b, "CastOp"), (0x2c, "ImplementsOp"), (0x30, "RandomNumber"),
    (0x31, "MBStringLength"), (0x32, "CharToAscii"), (0x33, "AsciiToChar"), (0x34, "GetTime"), (0x35, "MBStringExtract"), (0x36, "MBCharToAscii"), (0x37, "MBAsciiToChar"), (0x3a, "Delete"),
    (0x3b, "Delete2"), (0x3c, "DefineLocal"), (0x3d, "CallFunction"), (0x3e, "Return"), (0x3f, "Modulo"), (0x40, "NewObject"), (0x41, "DefineLocal2"), (0x42, "InitArray"), (0x43, "InitObject"),
    (0x44, "TypeOf"), (0x45, "TargetPath"), (0x46, "Enumerate"), (0x47, "Add2"), (0x48, "Less2"), (0x49, "Equals2"), (0x4a, "ToNumber"), (0x4b, "ToString"), (0x4c, "PushDuplicate"),
    (0x4d, "StackSwap"), (0x4e, "GetMember"), (0x4f, "SetMember"), (0x50, "Increment"), (0x51, "Decrement"), (0x52, "CallMethod"), (0x53, "NewMethod"), (0x54, "InstanceOf"), (0x55, "Enumerate2"),
    (0x60, "BitAnd"), (0x61, "BitOr"), (0x62, "BitXor"), (0x63, "BitLShift"), (0x64, "BitRShift"), (0x65, "BitURShift"), (0x66, "StrictEquals"), (0x67, "Greater"), (0x68, "StringGreater"),
    (0x69, "Extends"), (0x81, "GotoFrame"), (0x83, "GetUrl"), (0x87, "StoreRegister"), (0x88, "ConstantPool"), (0x8a, "WaitForFrame"), (0x8b, "SetTarget"), (0x8c, "GotoLabel"),
    (0x8d, "WaitForFrame2"), (0x8e, "DefineFunction2"), (0x8f, "Try"), (0x94, "With"), (0x96, "Push"), (0x99, "Jump"), (0x9a, "GetUrl2"), (0x9b, "DefineFunction"), (0x9d, "If"), (0x9e, "Call"),
    (0x9f, "GotoFrame2"),
];

const GOTO_FRAME: u8 = 0x81;
const GET_URL: u8 = 0x83;
const STORE_REGISTER: u8 = 0x87;
const CONSTANT_POOL: u8 = 0x88;
const WAIT_FOR_FRAME: u8 = 0x8a;
const SET_TARGET: u8 = 0x8b;
const GOTO_LABEL: u8 = 0x8c;
const WAIT_FOR_FRAME2: u8 = 0x8d;
const FUNCTION2: u8 = 0x8e;
const TRY: u8 = 0x8f;
const WITH: u8 = 0x94;
const PUSH: u8 = 0x96;
const JUMP: u8 = 0x99;
const FUNCTION: u8 = 0x9b;
const IF: u8 = 0x9d;

fn op_name(op: u8) -> Option<&'static str> {
    NAMES.iter().find(|(o, _)| *o == op).map(|(_, n)| *n)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    enc: &'static Encoding,
}

impl Reader<'_> {
    fn u8(&mut self) -> Option<u8> {
        self.pos += 1;

        self.data.get(self.pos - 1).copied()
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(self.u16()? as u32 | (self.u16()? as u32) << 16)
    }

    fn text(&mut self) -> Option<String> {
        let rest = self.data.get(self.pos..)?;
        let len = rest.iter().position(|b| *b == 0)?;
        self.pos += len + 1;

        Some(SwfStr::from_bytes(&rest[..len]).to_string_lossy(self.enc))
    }
}

struct Dis<'a> {
    r: Reader<'a>,
    pool: Vec<String>,
    marks: BTreeSet<usize>,
    lines: Vec<(usize, usize, String)>,
    depth: usize,
}

fn label(at: usize) -> String {
    format!("loc{at:04x}")
}

impl Dis<'_> {
    fn say(&mut self, at: usize, text: String) {
        self.lines.push((at, self.depth, text));
    }

    fn block(&mut self, len: usize) {
        let end = (self.r.pos + len).min(self.r.data.len());
        self.depth += 1;
        while self.r.pos < end {
            let at = self.r.pos;
            if self.one(at).is_none() {
                self.r.pos = end;
                let rest: String = self.r.data[at..end].iter().map(|b| format!(" {b:02x}")).collect();
                self.say(at, format!("Bytes{rest}"));
            }
        }

        self.depth -= 1;
    }

    fn one(&mut self, at: usize) -> Option<()> {
        let op = self.r.u8()?;
        if op < 0x80 {
            self.say(at, op_name(op).map(str::to_string).unwrap_or_else(|| format!("Bytes {op:02x}")));
            return Some(());
        }

        let len = self.r.u16()? as usize;
        let start = self.r.pos;
        let end = start + len;
        if end > self.r.data.len() {
            return None;
        }

        match op {
            FUNCTION | FUNCTION2 => return self.function(at, op),
            WITH => {
                let size = self.r.u16()? as usize;
                self.say(at, "With {".into());
                self.block(size);
                self.say(usize::MAX, "}".into());
                return Some(());
            }
            TRY => return self.tries(at),
            _ => {}
        }

        let args = self.payload(op, end);
        let full = match args {
            Some(a) if self.r.pos == end && op_name(op).is_some() => a,
            _ => {
                let raw: String = self.r.data[at..end].iter().map(|b| format!(" {b:02x}")).collect();
                self.r.pos = end;
                self.say(at, format!("Bytes{raw}"));
                return Some(());
            }
        };
        self.say(at, format!("{}{full}", op_name(op)?));

        Some(())
    }

    fn payload(&mut self, op: u8, end: usize) -> Option<String> {
        let out = match op {
            GOTO_FRAME => format!(" {}", self.r.u16()?),
            GET_URL => format!(" {} {}", quote(&self.r.text()?), quote(&self.r.text()?)),
            STORE_REGISTER | WAIT_FOR_FRAME2 | 0x9a => format!(" {}", self.r.u8()?),
            WAIT_FOR_FRAME => format!(" {} {}", self.r.u16()?, self.r.u8()?),
            SET_TARGET | GOTO_LABEL => format!(" {}", quote(&self.r.text()?)),
            JUMP | IF => {
                let rel = self.r.u16()? as i16;
                let to = self.r.pos.wrapping_add_signed(rel as isize);
                self.marks.insert(to);

                format!(" {}", label(to))
            }
            0x9f => {
                let flags = self.r.u8()?;
                match flags & 2 {
                    0 => format!(" {flags}"),
                    _ => format!(" {flags} {}", self.r.u16()?),
                }
            }
            CONSTANT_POOL => {
                let n = self.r.u16()?;
                self.pool = (0..n).map_while(|_| self.r.text()).collect();

                self.pool.iter().map(|s| format!(" {}", quote(s))).collect()
            }
            PUSH => {
                let mut out = String::new();
                while self.r.pos < end {
                    let v = self.value()?;
                    let _ = write!(out, " {v}");
                }

                out
            }
            _ => self.r.data[self.r.pos..end].iter().map(|b| format!(" {b:02x}")).collect(),
        };

        Some(out)
    }

    fn value(&mut self) -> Option<String> {
        let kind = self.r.u8()?;
        let out = match kind {
            0 => format!("str:{}", quote(&self.r.text()?)),
            1 => format!("float:{:?}", f32::from_bits(self.r.u32()?)),
            2 => "null".into(),
            3 => "undefined".into(),
            4 => format!("reg:{}", self.r.u8()?),
            5 => (self.r.u8()? != 0).to_string(),
            6 => {
                let hi = self.r.u32()? as u64;

                format!("double:{:?}", f64::from_bits(hi << 32 | self.r.u32()? as u64))
            }
            7 => (self.r.u32()? as i32).to_string(),
            8 | 9 => {
                let i = match kind {
                    8 => self.r.u8()? as usize,
                    _ => self.r.u16()? as usize,
                };

                self.pool.get(i).map(|s| quote(s)).unwrap_or_else(|| format!("const:{i}"))
            }
            _ => return None,
        };

        Some(out)
    }

    fn function(&mut self, at: usize, op: u8) -> Option<()> {
        let name = self.r.text()?;
        let count = self.r.u16()?;
        let mut head = format!("{} {}", op_name(op)?, quote(&name));
        if op == FUNCTION2 {
            let _ = write!(head, " regs:{}", self.r.u8()?);
            let _ = write!(head, " flags:{}", self.r.u16()?);
        }

        for _ in 0..count {
            if op == FUNCTION2 {
                let _ = write!(head, " reg:{}", self.r.u8()?);
            }

            let _ = write!(head, " {}", quote(&self.r.text()?));
        }

        let size = self.r.u16()? as usize;
        self.say(at, format!("{head} {{"));
        let outer = self.pool.clone();
        self.block(size);
        self.pool = outer;
        self.say(usize::MAX, "}".into());

        Some(())
    }

    fn tries(&mut self, at: usize) -> Option<()> {
        let flags = self.r.u8()?;
        let sizes = [self.r.u16()?, self.r.u16()?, self.r.u16()?];
        let var = match flags & 4 {
            0 => quote(&self.r.text()?),
            _ => format!("reg:{}", self.r.u8()?),
        };
        self.say(at, "Try {".into());
        self.block(sizes[0] as usize);
        if flags & 1 != 0 {
            self.say(usize::MAX, format!("}} Catch {var} {{"));
            self.block(sizes[1] as usize);
        }

        if flags & 2 != 0 {
            self.say(usize::MAX, "} Finally {".into());
            self.block(sizes[2] as usize);
        }

        self.say(usize::MAX, "}".into());

        Some(())
    }
}

pub fn disassemble(version: u8, data: &[u8]) -> String {
    let r = Reader { data, pos: 0, enc: SwfStr::encoding_for_version(version) };
    let mut d = Dis { r, pool: Vec::new(), marks: BTreeSet::new(), lines: Vec::new(), depth: 0 };
    d.block(data.len());
    let mut out = String::new();
    for (at, depth, text) in &d.lines {
        if d.marks.remove(at) {
            let _ = writeln!(out, "{}:", label(*at));
        }

        let _ = writeln!(out, "{}{text}", "    ".repeat(*depth));
    }

    for at in d.marks {
        match at == data.len() {
            true => {
                let _ = writeln!(out, "{}:", label(at));
            }
            false => {
                let _ = writeln!(out, "{} = {}", label(at), at as isize);
            }
        }
    }

    out
}

pub fn rename(code: &str, f: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(code.len());
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            out.push(c);
            continue;
        }

        let text = read_text(&mut chars).unwrap_or_default();
        out.push_str(&quote(&f(&text).unwrap_or(text)));
    }

    out
}

struct Asm {
    out: Vec<u8>,
    pool: Vec<String>,
    enc: &'static Encoding,
    labels: HashMap<String, usize>,
    jumps: Vec<(usize, String)>,
    open: Vec<Open>,
}

enum Open {
    Body(usize, Vec<String>),
    Try { flags: usize, slot: usize },
}

#[derive(Debug)]
enum Word {
    Bare(String),
    Text(String),
    Reg(u8),
    Str(String),
}

fn words(line: &str) -> Result<Vec<Word>> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {}
            ';' => break,
            '"' => out.push(Word::Text(read_text(&mut chars)?)),
            c => {
                let mut w = c.to_string();
                while let Some(n) = chars.next_if(|n| !n.is_whitespace() && *n != '"') {
                    w.push(n);
                }

                let literal = w == "str:" && chars.next_if_eq(&'"').is_some();
                if literal {
                    out.push(Word::Str(read_text(&mut chars)?));
                    continue;
                }

                out.push(match w.strip_prefix("reg:") {
                    Some(n) => Word::Reg(n.parse()?),
                    None => Word::Bare(w),
                });
            }
        }
    }

    Ok(out)
}

fn bare(w: Option<&Word>) -> Result<&str> {
    match w {
        Some(Word::Bare(s)) => Ok(s),
        Some(other) => bail!("unexpected {other:?}"),
        None => bail!("missing operand"),
    }
}

fn quoted(w: Option<&Word>) -> Result<&str> {
    match w {
        Some(Word::Text(s) | Word::Str(s)) => Ok(s),
        _ => bail!("expected a quoted string"),
    }
}

impl Asm {
    fn u16(&mut self, v: u16) {
        self.out.extend(v.to_le_bytes());
    }

    fn text(&mut self, s: &str) {
        let (bytes, ..) = self.enc.encode(s);
        self.out.extend(bytes.iter().copied().filter(|b| *b != 0));
        self.out.push(0);
    }

    fn patch(&mut self, at: usize, len: usize) -> Result<()> {
        let v = u16::try_from(len).map_err(|_| anyhow!("block is longer than 65535 bytes"))?;
        self.out[at..at + 2].copy_from_slice(&v.to_le_bytes());

        Ok(())
    }

    fn line(&mut self, w: &[Word]) -> Result<()> {
        let head = bare(w.first())?;
        if let Some(l) = head.strip_suffix(':') {
            self.labels.insert(l.to_string(), self.out.len());
            return Ok(());
        }

        if matches!(w.get(1), Some(Word::Bare(s)) if s == "=") {
            self.labels.insert(head.to_string(), bare(w.get(2))?.parse::<isize>()? as usize);
            return Ok(());
        }

        if head == "}" {
            return self.close(w);
        }

        if head == "Bytes" {
            for b in &w[1..] {
                self.out.push(u8::from_str_radix(bare(Some(b))?, 16)?);
            }

            return Ok(());
        }

        let op = NAMES.iter().find(|(_, n)| *n == head).map(|(o, _)| *o).ok_or_else(|| anyhow!("unknown action {head}"))?;
        self.out.push(op);
        if op < 0x80 {
            return Ok(());
        }

        let size = self.out.len();
        self.u16(0);
        self.payload(op, &w[1..])?;
        if !matches!(op, FUNCTION | FUNCTION2 | WITH | TRY) {
            let len = self.out.len() - size - 2;
            self.patch(size, len)?;
        }

        Ok(())
    }

    fn payload(&mut self, op: u8, w: &[Word]) -> Result<()> {
        match op {
            GOTO_FRAME => self.u16(bare(w.first())?.parse()?),
            GET_URL => {
                self.text(quoted(w.first())?);
                self.text(quoted(w.get(1))?);
            }
            STORE_REGISTER | WAIT_FOR_FRAME2 | 0x9a => self.out.push(bare(w.first())?.parse()?),
            WAIT_FOR_FRAME => {
                self.u16(bare(w.first())?.parse()?);
                self.out.push(bare(w.get(1))?.parse()?);
            }
            SET_TARGET | GOTO_LABEL => self.text(quoted(w.first())?),
            JUMP | IF => {
                self.jumps.push((self.out.len(), bare(w.first())?.to_string()));
                self.u16(0);
            }
            0x9f => {
                self.out.push(bare(w.first())?.parse()?);
                if w.len() > 1 {
                    self.u16(bare(w.get(1))?.parse()?);
                }
            }
            CONSTANT_POOL => {
                self.pool = w.iter().map(|x| quoted(Some(x)).map(str::to_string)).collect::<Result<_>>()?;
                self.u16(self.pool.len() as u16);
                for s in self.pool.clone() {
                    self.text(&s);
                }
            }
            PUSH => {
                for x in w {
                    self.value(x)?;
                }
            }
            FUNCTION | FUNCTION2 => self.function(op, w)?,
            WITH => {
                let at = self.out.len() - 2;
                self.patch(at, 2)?;
                self.open.push(Open::Body(self.out.len(), self.pool.clone()));
                self.u16(0);
            }
            TRY => {
                let flags = self.out.len();
                self.out.extend([0; 7]);
                let body = self.out.len();
                self.open.push(Open::Try { flags, slot: 0 });
                self.labels.insert(format!("try {flags}"), body);
            }
            _ => {
                for b in w {
                    self.out.push(u8::from_str_radix(bare(Some(b))?, 16)?);
                }
            }
        }

        Ok(())
    }

    fn function(&mut self, op: u8, w: &[Word]) -> Result<()> {
        let size = self.out.len() - 2;
        self.text(quoted(w.first())?);
        let count = self.out.len();
        self.u16(0);
        let mut n = 0;
        for x in &w[1..] {
            match x {
                Word::Bare(s) if s == "{" => {}
                Word::Bare(s) => match s.split_once(':') {
                    Some(("regs", v)) if op == FUNCTION2 => self.out.push(v.parse()?),
                    Some(("flags", v)) if op == FUNCTION2 => self.u16(v.parse()?),
                    _ => bail!("unexpected {s}"),
                },
                Word::Reg(r) => self.out.push(*r),
                Word::Text(s) | Word::Str(s) => {
                    n += 1;
                    self.text(s);
                }
            }
        }

        self.patch(count, n)?;
        let len = self.out.len() - size;
        self.patch(size, len)?;
        self.open.push(Open::Body(self.out.len(), self.pool.clone()));
        self.u16(0);

        Ok(())
    }

    fn close(&mut self, w: &[Word]) -> Result<()> {
        let (flags, slot) = match self.open.pop() {
            Some(Open::Body(at, pool)) => {
                self.pool = pool;
                let len = self.out.len() - at - 2;
                return self.patch(at, len);
            }
            Some(Open::Try { flags, slot }) => (flags, slot),
            None => bail!("stray }}"),
        };
        let key = format!("try {flags}");
        let start = self.labels[&key];
        let len = self.out.len() - start;
        self.patch(flags + 1 + slot * 2, len)?;
        let next = match w.get(1) {
            Some(Word::Bare(s)) => s.as_str(),
            _ => "",
        };
        let slot = match next {
            "Catch" => 1,
            "Finally" => 2,
            _ => 0,
        };
        if slot == 1 {
            self.out[flags] |= 1;
            let var_at = flags + 7;
            let bytes = match w.get(2) {
                Some(Word::Reg(r)) => {
                    self.out[flags] |= 4;

                    vec![*r]
                }
                other => {
                    let mut b = self.enc.encode(quoted(other)?).0.into_owned();
                    b.push(0);

                    b
                }
            };
            self.widen(var_at, &bytes);
        }

        if slot == 2 {
            self.out[flags] |= 2;
        }

        if slot > 0 {
            self.labels.insert(key, self.out.len());
            self.open.push(Open::Try { flags, slot });
            return Ok(());
        }

        self.labels.remove(&key);
        if self.out[flags] & 1 == 0 {
            self.widen(flags + 7, &[0]);
        }

        let head = 7 + match self.out[flags] & 4 {
            0 => self.out[flags + 7..].iter().position(|b| *b == 0).unwrap_or(0) + 1,
            _ => 1,
        };

        self.patch(flags - 2, head)
    }

    fn widen(&mut self, at: usize, bytes: &[u8]) {
        self.out.splice(at..at, bytes.iter().copied());
        let by = bytes.len();
        self.labels.values_mut().filter(|v| **v >= at).for_each(|v| *v += by);
        self.jumps.iter_mut().filter(|(v, _)| *v >= at).for_each(|(v, _)| *v += by);
    }
}

pub fn assemble(version: u8, text: &str) -> Result<Vec<u8>> {
    let mut a = Asm { out: Vec::new(), pool: Vec::new(), enc: SwfStr::encoding_for_version(version), labels: HashMap::new(), jumps: Vec::new(), open: Vec::new() };
    for (n, raw) in text.lines().enumerate() {
        let list = words(raw).map_err(|e| anyhow!("line {}: {e}", n + 1))?;
        if list.is_empty() {
            continue;
        }

        a.line(&list).map_err(|e| anyhow!("line {}: {e}", n + 1))?;
    }

    if !a.open.is_empty() {
        bail!("a block is missing its closing }}");
    }

    for (at, l) in std::mem::take(&mut a.jumps) {
        let to = *a.labels.get(&l).ok_or_else(|| anyhow!("no label named {l}"))?;
        let rel = to as isize - at as isize - 2;
        let v = i16::try_from(rel).map_err(|_| anyhow!("jump to {l} is too far"))?;
        a.out[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }

    Ok(a.out)
}

impl Asm {
    fn value(&mut self, w: &Word) -> Result<()> {
        match w {
            Word::Reg(r) => self.out.extend([4, *r]),
            Word::Str(s) => {
                self.out.push(0);
                self.text(s);
            }
            Word::Text(s) => match self.pool.iter().position(|p| p == s) {
                Some(i) if i < 256 => self.out.extend([8, i as u8]),
                Some(i) => {
                    self.out.push(9);
                    self.u16(i as u16);
                }
                None => {
                    self.out.push(0);
                    self.text(s);
                }
            },
            Word::Bare(s) => self.plain(s)?,
        }

        Ok(())
    }

    fn plain(&mut self, s: &str) -> Result<()> {
        match s {
            "null" => self.out.push(2),
            "undefined" => self.out.push(3),
            "true" => self.out.extend([5, 1]),
            "false" => self.out.extend([5, 0]),
            _ => match s.split_once(':') {
                Some(("float", v)) => {
                    self.out.push(1);
                    self.out.extend(v.parse::<f32>()?.to_le_bytes());
                }
                Some(("double", v)) => {
                    let bits = v.parse::<f64>()?.to_bits();
                    self.out.push(6);
                    self.out.extend(((bits >> 32) as u32).to_le_bytes());
                    self.out.extend((bits as u32).to_le_bytes());
                }
                Some(("const", v)) => {
                    self.out.push(9);
                    self.u16(v.parse()?);
                }
                _ => {
                    let v: i32 = s.parse().map_err(|_| anyhow!("can't push {s}"))?;
                    self.out.push(7);
                    self.out.extend(v.to_le_bytes());
                }
            },
        }

        Ok(())
    }
}
