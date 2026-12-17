use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

use anyhow::{Result, anyhow, bail};
use swf::avm2::types::{AbcFile, Exception, Index, Method, Multiname, Namespace};

use super::avm2::Abc;
use super::print::quote;

const TABLE: &[(u8, &str, &str)] = &[
    (0x01, "bkpt", ""), (0x02, "nop", ""), (0x03, "throw", ""), (0x04, "getsuper", "m"), (0x05, "setsuper", "m"), (0x06, "dxns", "s"), (0x07, "dxnslate", ""), (0x08, "kill", "u"), (0x09, "label", ""),
    (0x0c, "ifnlt", "o"), (0x0d, "ifnle", "o"), (0x0e, "ifngt", "o"), (0x0f, "ifnge", "o"), (0x10, "jump", "o"), (0x11, "iftrue", "o"), (0x12, "iffalse", "o"), (0x13, "ifeq", "o"), (0x14, "ifne", "o"),
    (0x15, "iflt", "o"), (0x16, "ifle", "o"), (0x17, "ifgt", "o"), (0x18, "ifge", "o"), (0x19, "ifstricteq", "o"), (0x1a, "ifstrictne", "o"), (0x1b, "lookupswitch", "w"), (0x1c, "pushwith", ""), (0x1d, "popscope", ""),
    (0x1e, "nextname", ""), (0x1f, "hasnext", ""), (0x20, "pushnull", ""), (0x21, "pushundefined", ""), (0x23, "nextvalue", ""), (0x24, "pushbyte", "b"), (0x25, "pushshort", "h"), (0x26, "pushtrue", ""), (0x27, "pushfalse", ""),
    (0x28, "pushnan", ""), (0x29, "pop", ""), (0x2a, "dup", ""), (0x2b, "swap", ""), (0x2c, "pushstring", "s"), (0x2d, "pushint", "i"), (0x2e, "pushuint", "n"), (0x2f, "pushdouble", "d"), (0x30, "pushscope", ""), (0x31, "pushnamespace", "p"),
    (0x32, "hasnext2", "uu"), (0x35, "li8", ""), (0x36, "li16", ""), (0x37, "li32", ""), (0x38, "lf32", ""), (0x39, "lf64", ""), (0x3a, "si8", ""), (0x3b, "si16", ""), (0x3c, "si32", ""), (0x3d, "sf32", ""), (0x3e, "sf64", ""),
    (0x40, "newfunction", "u"), (0x41, "call", "u"), (0x42, "construct", "u"), (0x43, "callmethod", "uu"), (0x44, "callstatic", "uu"), (0x45, "callsuper", "mu"), (0x46, "callproperty", "mu"), (0x47, "returnvoid", ""), (0x48, "returnvalue", ""),
    (0x49, "constructsuper", "u"), (0x4a, "constructprop", "mu"), (0x4c, "callproplex", "mu"), (0x4e, "callsupervoid", "mu"), (0x4f, "callpropvoid", "mu"), (0x50, "sxi1", ""), (0x51, "sxi8", ""), (0x52, "sxi16", ""), (0x53, "applytype", "u"),
    (0x55, "newobject", "u"), (0x56, "newarray", "u"), (0x57, "newactivation", ""), (0x58, "newclass", "u"), (0x59, "getdescendants", "m"), (0x5a, "newcatch", "u"), (0x5d, "findpropstrict", "m"), (0x5e, "findproperty", "m"), (0x5f, "finddef", "m"),
    (0x60, "getlex", "m"), (0x61, "setproperty", "m"), (0x62, "getlocal", "u"), (0x63, "setlocal", "u"), (0x64, "getglobalscope", ""), (0x65, "getscopeobject", "c"), (0x66, "getproperty", "m"), (0x67, "getouterscope", "u"), (0x68, "initproperty", "m"),
    (0x6a, "deleteproperty", "m"), (0x6c, "getslot", "u"), (0x6d, "setslot", "u"), (0x6e, "getglobalslot", "u"), (0x6f, "setglobalslot", "u"), (0x70, "convert_s", ""), (0x71, "esc_xelem", ""), (0x72, "esc_xattr", ""), (0x73, "convert_i", ""),
    (0x74, "convert_u", ""), (0x75, "convert_d", ""), (0x76, "convert_b", ""), (0x77, "convert_o", ""), (0x78, "checkfilter", ""), (0x80, "coerce", "m"), (0x81, "coerce_b", ""), (0x82, "coerce_a", ""), (0x83, "coerce_i", ""), (0x84, "coerce_d", ""),
    (0x85, "coerce_s", ""), (0x86, "astype", "m"), (0x87, "astypelate", ""), (0x88, "coerce_u", ""), (0x89, "coerce_o", ""), (0x90, "negate", ""), (0x91, "increment", ""), (0x92, "inclocal", "u"), (0x93, "decrement", ""), (0x94, "declocal", "u"),
    (0x95, "typeof", ""), (0x96, "not", ""), (0x97, "bitnot", ""), (0xa0, "add", ""), (0xa1, "subtract", ""), (0xa2, "multiply", ""), (0xa3, "divide", ""), (0xa4, "modulo", ""), (0xa5, "lshift", ""), (0xa6, "rshift", ""), (0xa7, "urshift", ""),
    (0xa8, "bitand", ""), (0xa9, "bitor", ""), (0xaa, "bitxor", ""), (0xab, "equals", ""), (0xac, "strictequals", ""), (0xad, "lessthan", ""), (0xae, "lessequals", ""), (0xaf, "greaterthan", ""), (0xb0, "greaterequals", ""), (0xb1, "instanceof", ""),
    (0xb2, "istype", "m"), (0xb3, "istypelate", ""), (0xb4, "in", ""), (0xc0, "increment_i", ""), (0xc1, "decrement_i", ""), (0xc2, "inclocal_i", "u"), (0xc3, "declocal_i", "u"), (0xc4, "negate_i", ""), (0xc5, "add_i", ""), (0xc6, "subtract_i", ""),
    (0xc7, "multiply_i", ""), (0xd0, "getlocal0", ""), (0xd1, "getlocal1", ""), (0xd2, "getlocal2", ""), (0xd3, "getlocal3", ""), (0xd4, "setlocal0", ""), (0xd5, "setlocal1", ""), (0xd6, "setlocal2", ""), (0xd7, "setlocal3", ""),
    (0xef, "debug", "csuu"), (0xf0, "debugline", "u"), (0xf1, "debugfile", "s"), (0xf2, "bkptline", "u"), (0xf3, "timestamp", ""),
];

pub struct Cursor<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl Cursor<'_> {
    fn byte(&mut self) -> Option<u8> {
        self.pos += 1;

        self.data.get(self.pos - 1).copied()
    }

    pub fn u30(&mut self) -> Option<u32> {
        let mut out = 0u32;
        for shift in (0..35).step_by(7) {
            let b = self.byte()?;
            out |= ((b & 0x7f) as u32).checked_shl(shift).unwrap_or(0);
            if b & 0x80 == 0 {
                break;
            }
        }

        Some(out)
    }

    fn s24(&mut self) -> Option<i32> {
        let (a, b, c) = (self.byte()? as i32, self.byte()? as i32, self.byte()? as i8 as i32);

        Some(a | b << 8 | c << 16)
    }
}

struct Line {
    at: usize,
    text: String,
    to: Vec<usize>,
    names: Vec<u32>,
}

fn decode(abc: &Abc, code: &[u8]) -> Vec<Line> {
    let mut c = Cursor { data: code, pos: 0 };
    let mut out = Vec::new();
    while c.pos < code.len() {
        let at = c.pos;
        match decode_one(abc, &mut c, at) {
            Some(l) => out.push(l),
            None => {
                c.pos = at + 1;
                out.push(Line { at, text: format!("byte 0x{:02x}", code[at]), to: Vec::new(), names: Vec::new() });
            }
        }
    }

    out
}

fn decode_one(abc: &Abc, c: &mut Cursor, at: usize) -> Option<Line> {
    let op = c.byte()?;
    let (_, word, kinds) = TABLE.iter().find(|(o, ..)| *o == op)?;
    let mut text = word.to_string();
    let mut to = Vec::new();
    let mut names = Vec::new();
    for (i, k) in kinds.chars().enumerate() {
        text.push_str(match i {
            0 => " ",
            _ => ", ",
        });
        let part = match k {
            'u' => c.u30()?.to_string(),
            'c' => c.byte()?.to_string(),
            'b' => (c.byte()? as i8).to_string(),
            'h' => (c.u30()? as i16).to_string(),
            's' => quote(&abc.string(Index::new(c.u30()?))),
            'm' => {
                names.push(c.u30()?);

                show_name(abc, names[names.len() - 1])
            }
            'i' => abc.file.constant_pool.ints.get((c.u30()? as usize).checked_sub(1)?)?.to_string(),
            'n' => abc.file.constant_pool.uints.get((c.u30()? as usize).checked_sub(1)?)?.to_string(),
            'd' => format!("{:?}", abc.file.constant_pool.doubles.get((c.u30()? as usize).checked_sub(1)?)?),
            'p' => format!("#{}", c.u30()?),
            'o' => {
                let rel = c.s24()?;
                to.push(c.pos.wrapping_add_signed(rel as isize));

                label(to[0])
            }
            _ => {
                let first = c.s24()?;
                to.push(at.wrapping_add_signed(first as isize));
                for _ in 0..=c.u30()? {
                    let rel = c.s24()?;
                    to.push(at.wrapping_add_signed(rel as isize));
                }

                let spots: Vec<String> = to.iter().map(|t| label(*t)).collect();

                format!("{}, [{}]", spots[0], spots[1..].join(", "))
            }
        };
        text.push_str(&part);
    }

    Some(Line { at, text, to, names })
}

pub fn names_in(abc: &Abc, code: &[u8]) -> Vec<u32> {
    decode(abc, code).into_iter().flat_map(|l| l.names).collect()
}

fn label(at: usize) -> String {
    format!("ofs{at:04x}")
}

fn show_ns(abc: &Abc, ns: &Namespace) -> String {
    let (word, s) = match ns {
        Namespace::Namespace(s) => ("Namespace", s),
        Namespace::Package(s) => ("Package", s),
        Namespace::PackageInternal(s) => ("PackageInternal", s),
        Namespace::Protected(s) => ("Protected", s),
        Namespace::Explicit(s) => ("Explicit", s),
        Namespace::StaticProtected(s) => ("StaticProtected", s),
        Namespace::Private(s) => ("Private", s),
    };

    format!("{word}({})", quote(&abc.string(*s)))
}

fn show_name(abc: &Abc, i: u32) -> String {
    let full = match abc.multiname(Index::new(i)) {
        Some(Multiname::QName { namespace, name }) => {
            let ns = abc.namespace(*namespace).map(|n| show_ns(abc, n)).unwrap_or_else(|| "*".into());

            format!("{ns}::{}", quote(&abc.string(*name)))
        }
        Some(Multiname::Multiname { name, .. }) => format!("Multiname({})", quote(&abc.string(*name))),
        Some(Multiname::MultinameL { .. }) => "MultinameL".into(),
        Some(_) => abc.local_name(Index::new(i)),
        None => "*".into(),
    };

    format!("#{i} /* {full} */")
}

pub fn disassemble(abc: &Abc, m: Index<Method>) -> String {
    let body = match abc.body_of(m) {
        Some(b) => b,
        None => return "; native or abstract method, no code\n".into(),
    };
    let lines = decode(abc, &body.code);
    let mut marks: BTreeSet<usize> = lines.iter().flat_map(|l| l.to.iter().copied()).collect();
    let mut out = format!(".maxstack {}\n.locals {}\n.initscope {}\n.maxscope {}\n", body.max_stack, body.num_locals, body.init_scope_depth, body.max_scope_depth);
    for e in &body.exceptions {
        let ends = [e.from_offset as usize, e.to_offset as usize, e.target_offset as usize];
        marks.extend(ends);
        let _ = writeln!(out, ".try {} {} {} type {} name {}", label(ends[0]), label(ends[1]), label(ends[2]), show_name(abc, e.type_name.as_u30()), show_name(abc, e.variable_name.as_u30()));
    }

    for m in marks.iter().filter(|m| **m != body.code.len() && !lines.iter().any(|l| l.at == **m)) {
        let _ = writeln!(out, "{} = {}", label(*m), *m as isize);
    }

    for l in &lines {
        if marks.contains(&l.at) {
            let _ = writeln!(out, "{}:", label(l.at));
        }

        let _ = writeln!(out, "    {}", l.text);
    }

    if marks.contains(&body.code.len()) {
        let _ = writeln!(out, "{}:", label(body.code.len()));
    }

    out
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Text(String),
}

fn tokens(line: &str) -> Result<Vec<Token>> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | ',' | '[' | ']' => {}
            ';' => break,
            '/' if chars.peek() == Some(&'*') => {
                let rest: String = chars.by_ref().collect();
                let end = rest.find("*/").ok_or_else(|| anyhow!("unclosed comment"))?;
                out.extend(tokens(&rest[end + 2..])?);
                break;
            }
            '"' => out.push(Token::Text(read_text(&mut chars)?)),
            c => {
                let mut word = c.to_string();
                while let Some(n) = chars.next_if(|n| !matches!(n, ' ' | '\t' | ',' | '[' | ']' | ';')) {
                    word.push(n);
                }

                out.push(Token::Word(word));
            }
        }
    }

    Ok(out)
}

pub fn read_text(chars: &mut std::iter::Peekable<std::str::Chars>) -> Result<String> {
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok(out),
            '\\' => {
                let next = chars.next().ok_or_else(|| anyhow!("string ends in a backslash"))?;
                out.push(match next {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'x' => {
                        let hex: String = chars.by_ref().take(2).collect();

                        char::from(u8::from_str_radix(&hex, 16)?)
                    }
                    other => other,
                });
            }
            c => out.push(c),
        }
    }

    bail!("unclosed string")
}

pub fn put_u30(out: &mut Vec<u8>, mut v: u32) {
    while v > 0x7f {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }

    out.push(v as u8);
}

pub fn put_s24(out: &mut [u8], at: usize, v: i32) {
    out[at..at + 3].copy_from_slice(&v.to_le_bytes()[..3]);
}

pub fn intern<T: PartialEq + Clone>(pool: &mut Vec<T>, v: T) -> u32 {
    let at = pool.iter().position(|x| *x == v).unwrap_or_else(|| {
        pool.push(v);

        pool.len() - 1
    });

    at as u32 + 1
}

struct Asm<'a> {
    file: &'a mut AbcFile,
    code: Vec<u8>,
    labels: HashMap<String, usize>,
    fixes: Vec<(usize, usize, String)>,
}

fn word(t: Option<&Token>) -> Result<&str> {
    match t {
        Some(Token::Word(w)) => Ok(w),
        Some(Token::Text(t)) => bail!("did not expect the string {}", quote(t)),
        None => bail!("missing operand"),
    }
}

fn index(t: Option<&Token>) -> Result<u32> {
    let w = word(t)?;
    if w == "*" {
        return Ok(0);
    }

    w.strip_prefix('#').ok_or_else(|| anyhow!("expected a #index, found {w}"))?.parse().map_err(|_| anyhow!("bad index {w}"))
}

impl Asm<'_> {
    fn operand(&mut self, kind: char, t: Option<&Token>, start: usize) -> Result<()> {
        match kind {
            'u' => put_u30(&mut self.code, word(t)?.parse()?),
            'c' => self.code.push(word(t)?.parse()?),
            'b' => self.code.push(word(t)?.parse::<i8>()? as u8),
            'h' => put_u30(&mut self.code, word(t)?.parse::<i16>()? as i32 as u32),
            'm' | 'p' => {
                let i = index(t)?;
                let limit = self.file.constant_pool.multinames.len().max(self.file.constant_pool.namespaces.len()) as u32;
                if i > limit {
                    bail!("index #{i} is outside the constant pool");
                }

                put_u30(&mut self.code, i);
            }
            's' => {
                let text = match t {
                    Some(Token::Text(s)) => s.clone().into_bytes(),
                    _ => bail!("expected a quoted string"),
                };
                let i = intern(&mut self.file.constant_pool.strings, text);
                put_u30(&mut self.code, i);
            }
            'i' => {
                let i = intern(&mut self.file.constant_pool.ints, word(t)?.parse()?);
                put_u30(&mut self.code, i);
            }
            'n' => {
                let i = intern(&mut self.file.constant_pool.uints, word(t)?.parse()?);
                put_u30(&mut self.code, i);
            }
            'd' => {
                let i = intern(&mut self.file.constant_pool.doubles, word(t)?.parse()?);
                put_u30(&mut self.code, i);
            }
            _ => self.offset(t, start)?,
        }

        Ok(())
    }

    fn offset(&mut self, t: Option<&Token>, base: usize) -> Result<()> {
        self.fixes.push((self.code.len(), base, word(t)?.to_string()));
        self.code.extend([0; 3]);

        Ok(())
    }

    fn line(&mut self, list: &[Token]) -> Result<()> {
        let name = word(list.first())?;
        if name == "byte" {
            let hex = word(list.get(1))?.trim_start_matches("0x");
            self.code.push(u8::from_str_radix(hex, 16)?);
            return Ok(());
        }

        let (op, _, kinds) = TABLE.iter().find(|(_, w, _)| *w == name).ok_or_else(|| anyhow!("unknown instruction {name}"))?;
        let start = self.code.len();
        self.code.push(*op);
        match *kinds {
            "o" => {
                self.offset(list.get(1), start + 4)?;
            }
            "w" => {
                self.offset(list.get(1), start)?;
                let rest = &list[2..];
                if rest.is_empty() {
                    bail!("lookupswitch needs at least one case");
                }

                put_u30(&mut self.code, rest.len() as u32 - 1);
                for t in rest {
                    self.offset(Some(t), start)?;
                }
            }
            kinds => {
                for (i, k) in kinds.chars().enumerate() {
                    self.operand(k, list.get(i + 1), start)?;
                }

                if list.len() > kinds.len() + 1 {
                    bail!("too many operands for {name}");
                }
            }
        }

        Ok(())
    }

    fn at(&self, name: &str) -> Result<usize> {
        self.labels.get(name).copied().ok_or_else(|| anyhow!("no label named {name}"))
    }
}

pub fn assemble(file: &mut AbcFile, m: Index<Method>, text: &str) -> Result<()> {
    let slot = file.methods.get(m.as_u30() as usize).and_then(|m| m.body).ok_or_else(|| anyhow!("this method has no body"))?.as_u30() as usize;
    let mut body = file.method_bodies[slot].clone();
    let mut tries: Vec<Vec<Token>> = Vec::new();
    let mut asm = Asm { file, code: Vec::new(), labels: HashMap::new(), fixes: Vec::new() };
    for (n, raw) in text.lines().enumerate() {
        let wrap = |e: anyhow::Error| anyhow!("line {}: {e}", n + 1);
        let list = tokens(raw).map_err(wrap)?;
        let head = match list.first() {
            Some(Token::Word(w)) => w.as_str(),
            Some(_) => return Err(wrap(anyhow!("a line can't start with a string"))),
            None => continue,
        };
        if let Some(l) = head.strip_suffix(':') {
            asm.labels.insert(l.to_string(), asm.code.len());
            continue;
        }

        if matches!(list.get(1), Some(Token::Word(w)) if w == "=") {
            let at = word(list.get(2)).and_then(|w| Ok(w.parse::<isize>()?)).map_err(wrap)?;
            asm.labels.insert(head.to_string(), at as usize);
            continue;
        }

        let number = || word(list.get(1)).and_then(|w| Ok(w.parse::<u32>()?)).map_err(wrap);
        match head {
            ".maxstack" => body.max_stack = number()?,
            ".locals" => body.num_locals = number()?,
            ".initscope" => body.init_scope_depth = number()?,
            ".maxscope" => body.max_scope_depth = number()?,
            ".try" => tries.push(list),
            _ => asm.line(&list).map_err(wrap)?,
        }
    }

    for (at, base, name) in std::mem::take(&mut asm.fixes) {
        let to = asm.at(&name)?;
        put_s24(&mut asm.code, at, to as i32 - base as i32);
    }

    let mut exceptions = Vec::new();
    for t in &tries {
        let spot = |i: usize| word(t.get(i)).and_then(|w| asm.at(w)).map(|v| v as u32);
        exceptions.push(Exception { from_offset: spot(1)?, to_offset: spot(2)?, target_offset: spot(3)?, type_name: Index::new(index(t.get(5))?), variable_name: Index::new(index(t.get(7))?) });
    }

    body.exceptions = exceptions;
    body.code = asm.code;
    file.method_bodies[slot] = body;

    Ok(())
}
