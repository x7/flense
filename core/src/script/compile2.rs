use std::collections::BTreeSet;

use anyhow::{Result, anyhow, bail};

use super::ast::{Case, Catch, Expr, Function, Label, Stmt, assign, binary, call, lit, member, name, unary};
use super::parse::{ClassSrc, MemberSrc, Role, Source, parse};
use super::pcode2;
use super::print::{is_ident, quote};

struct Hold {
    label: Label,
    out: usize,
    again: Option<usize>,
    drains: bool,
}

#[derive(Default)]
pub struct Casts {
    classes: BTreeSet<String>,
    cast: BTreeSet<String>,
    called: BTreeSet<String>,
}

struct Gen {
    casts: Casts,
    version: u8,
    lines: Vec<String>,
    count: usize,
    holds: Vec<Hold>,
    pool: Vec<String>,
    regs: BTreeSet<u8>,
    spare: u8,
}

fn reg_of(n: &str) -> Option<u8> {
    n.strip_prefix("_loc")?.strip_suffix('_')?.parse().ok()
}

#[derive(Default)]
struct Use {
    read: BTreeSet<String>,
    set: BTreeSet<String>,
    shared: BTreeSet<String>,
}

impl Use {
    fn inner(&mut self, f: &mut Function) {
        let mut deep = Use::default();
        deep.look(&mut f.body);
        let own = |n: &&String| !deep.set.contains(*n) && !f.params.iter().any(|p| p.name == **n);
        self.shared.extend(deep.read.iter().filter(own).cloned());
        self.shared.extend(deep.shared.iter().filter(own).cloned());
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Name(n) if reg_of(n).is_some() => {
                self.read.insert(n.clone());
            }
            Expr::Assign(_, to, _) | Expr::Post(to, _) | Expr::Unary("++" | "--", to) => self.target(to),
            Expr::Func(f) => return self.inner(f),
            _ => {}
        }

        e.each(&mut |x| self.expr(x));
    }

    fn target(&mut self, e: &Expr) {
        if let Expr::Name(n) = e {
            self.set.insert(n.clone());
        }
    }

    fn look(&mut self, body: &mut [Stmt]) {
        for s in body {
            match s {
                Stmt::Func(f) => {
                    self.inner(f);
                    continue;
                }
                Stmt::Var(n, ..) => {
                    self.set.insert(n.clone());
                }
                Stmt::ForIn { key, .. } => self.target(key),
                Stmt::Try(_, catches, _) => self.shared.extend(catches.iter().map(|c| c.name.clone())),
                _ => {}
            }

            s.own_exprs(&mut |e| self.expr(e));
            s.bodies(&mut |b| self.look(b));
        }
    }
}

fn registers(body: &[Stmt], params: &[String], limit: u8) -> BTreeSet<u8> {
    let mut usage = Use::default();
    usage.look(&mut body.to_vec());
    let all = usage.read.iter().chain(&usage.set);

    all.filter(|n| !usage.shared.contains(*n) && !params.contains(n)).filter_map(|n| reg_of(n)).filter(|r| *r < limit).collect()
}

fn builtin_value(f: &str) -> Option<(&'static str, usize)> {
    let out = match f {
        "int" => ("ToInteger", 1),
        "ord" => ("CharToAscii", 1),
        "chr" => ("AsciiToChar", 1),
        "mbord" => ("MBCharToAscii", 1),
        "mbchr" => ("MBAsciiToChar", 1),
        "length" => ("StringLength", 1),
        "mblength" => ("MBStringLength", 1),
        "substring" => ("StringExtract", 3),
        "mbsubstring" => ("MBStringExtract", 3),
        "random" => ("RandomNumber", 1),
        "targetPath" => ("TargetPath", 1),
        "getTimer" => ("GetTime", 0),
        "Number" => ("ToNumber", 1),
        "String" => ("ToString", 1),
        _ => return None,
    };

    Some(out)
}

fn builtin_action(f: &str) -> Option<(&'static str, usize)> {
    let out = match f {
        "play" => ("Play", 0),
        "stop" => ("Stop", 0),
        "nextFrame" => ("NextFrame", 0),
        "prevFrame" => ("PreviousFrame", 0),
        "stopAllSounds" => ("StopSounds", 0),
        "toggleHighQuality" => ("ToggleQuality", 0),
        "stopDrag" => ("EndDrag", 0),
        "trace" => ("Trace", 1),
        "call" => ("Call", 1),
        "removeMovieClip" => ("RemoveSprite", 1),
        _ => return None,
    };

    Some(out)
}

const NOT_CASTS: [&str; 9] = ["Number", "String", "Boolean", "Array", "Object", "Function", "ASSetPropFlags", "ASnative", "RegExp"];
const CLASSES: [&str; 26] = [
    "AsBroadcaster", "Button", "Camera", "Color", "ContextMenu", "ContextMenuItem", "Date", "Error", "LoadVars", "LocalConnection", "Microphone", "MovieClip", "MovieClipLoader",
    "NetConnection", "NetStream", "PrintJob", "SharedObject", "Sound", "TextField", "TextField.StyleSheet", "TextFormat", "TextSnapshot", "Video", "XML", "XMLNode", "XMLSocket",
];

impl Casts {
    pub fn new(classes: BTreeSet<String>, old: &mut [Stmt]) -> Casts {
        let mut out = Casts { classes, ..Default::default() };
        super::ast::walk_exprs(old, &mut |e| match e {
            Expr::Cast(kind, _) => {
                out.cast.insert(super::print::text(kind));
            }
            Expr::Call(f, _) => {
                out.called.insert(super::print::text(f));
            }
            _ => {}
        });

        out
    }

    fn learn(&mut self, src: &mut Source) {
        self.classes.extend(src.imports.iter().cloned());
        self.classes.extend(src.classes.iter().map(|c| c.path.clone()));
        let mut look = |e: &mut Expr| {
            if let Expr::New(kind, _) | Expr::Binary("instanceof", _, kind) = e {
                self.classes.insert(super::print::text(kind));
            }
        };
        super::ast::walk_exprs(&mut src.body, &mut look);
        src.events.iter_mut().for_each(|(_, b)| super::ast::walk_exprs(b, &mut look));
        for c in &mut src.classes {
            super::ast::walk_exprs(&mut c.setup, &mut look);
            for m in &mut c.members {
                match m {
                    MemberSrc::Method { func, .. } => super::ast::walk_exprs(&mut func.body, &mut look),
                    MemberSrc::Field { value: Some(v), .. } => v.walk(&mut look),
                    _ => {}
                }
            }
        }
    }

    fn has(&self, f: &Expr) -> bool {
        let full = super::print::text(f);
        match (self.cast.contains(&full), self.called.contains(&full)) {
            (true, false) => return true,
            (false, true) => return false,
            _ => {}
        }

        let short = full.rsplit('.').next().unwrap_or_default();
        let native = CLASSES.contains(&full.as_str()) || (full.matches('.').count() > 1 && (full.starts_with("flash.") || full.starts_with("mx.")));

        !NOT_CASTS.contains(&short) && short.starts_with(char::is_uppercase) && (native || self.classes.contains(&full))
    }
}

fn prop_index(e: &Expr) -> Option<usize> {
    match e {
        Expr::Name(n) => super::avm1::PROPS.iter().position(|p| p == n),
        _ => None,
    }
}

impl Gen {
    fn op(&mut self, s: impl Into<String>) {
        self.lines.push(s.into());
    }

    fn push(&mut self, v: &str) {
        if let Some(last) = self.lines.last_mut().filter(|l| l.starts_with("Push ")) {
            last.push(' ');
            last.push_str(v);
            return;
        }

        self.lines.push(format!("Push {v}"));
    }

    fn text(&mut self, s: &str) {
        if !self.pool.iter().any(|p| p == s) {
            self.pool.push(s.to_string());
        }

        self.push(&quote(s));
    }

    fn spot(&mut self) -> usize {
        self.count += 1;

        self.count
    }

    fn mark(&mut self, n: usize) {
        self.lines.push(format!("L{n}:"));
    }

    fn jump(&mut self, word: &str, n: usize) {
        self.lines.push(format!("{word} L{n}"));
    }

    fn relay(&mut self, from: usize) -> usize {
        let (skip, next) = (self.spot(), self.spot());
        self.jump("Jump", skip);
        self.mark(from);
        self.jump("Jump", next);
        self.mark(skip);

        next
    }

    fn literal(&mut self, s: &str) -> Result<()> {
        let v = match s {
            "true" | "false" | "null" | "undefined" => s.to_string(),
            "NaN" => "double:NaN".into(),
            "Infinity" => "double:inf".into(),
            "-Infinity" => "double:-inf".into(),
            n => format!("double:{:?}", n.parse::<f64>().map_err(|_| anyhow!("can't compile {s}"))?),
        };
        self.push(&v);

        Ok(())
    }

    fn int(&mut self, n: i64) {
        match i32::try_from(n) {
            Ok(v) => self.push(&v.to_string()),
            Err(_) => self.push(&format!("double:{:?}", n as f64)),
        }
    }

    fn args(&mut self, list: &[Expr]) -> Result<()> {
        for a in list.iter().rev() {
            self.value(a)?;
        }

        self.int(list.len() as i64);

        Ok(())
    }

    fn reg(&self, n: &str) -> Option<u8> {
        reg_of(n).filter(|r| self.regs.contains(r))
    }

    fn slot(&mut self, target: &Expr) -> Result<&'static str> {
        match target {
            Expr::Name(n) => {
                self.text(n);

                Ok("SetVariable")
            }
            Expr::Member(o, f) => {
                self.value(o)?;
                self.text(f);

                Ok("SetMember")
            }
            Expr::Index(o, k) => {
                self.value(o)?;
                self.value(k)?;

                Ok("SetMember")
            }
            Expr::Call(f, list) if **f == name("eval") && list.len() == 1 => {
                self.value(&list[0])?;

                Ok("SetVariable")
            }
            _ => bail!("{} can't be assigned to", super::print::text(target)),
        }
    }

    fn set(&mut self, target: &Expr, value: &Expr, keep: bool) -> Result<()> {
        if let Expr::Name(n) = target
            && let Some(r) = self.reg(n)
        {
            self.value(value)?;
            self.op(format!("StoreRegister {r}"));
            if !keep {
                self.op("Pop");
            }

            return Ok(());
        }

        let op = self.slot(target)?;
        self.value(value)?;
        if keep {
            self.op(format!("StoreRegister {}", self.spare));
        }

        self.op(op);
        if keep {
            self.push(&format!("reg:{}", self.spare));
        }

        Ok(())
    }

    fn assign(&mut self, e: &Expr, keep: bool) -> Result<bool> {
        let (target, value) = match e {
            Expr::Assign("=", t, v) => ((**t).clone(), (**v).clone()),
            Expr::Assign(op, t, v) => ((**t).clone(), binary(op_of(op), (**t).clone(), (**v).clone())),
            Expr::Unary("++", t) => ((**t).clone(), call(name("@inc"), vec![(**t).clone()])),
            Expr::Unary("--", t) => ((**t).clone(), call(name("@dec"), vec![(**t).clone()])),
            Expr::Post(t, op) => {
                if keep {
                    self.value(t)?;
                }

                let f = match *op {
                    "++" => "@inc",
                    _ => "@dec",
                };
                self.set(t, &call(name(f), vec![(**t).clone()]), false)?;

                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.set(&target, &value, keep)?;

        Ok(true)
    }

    fn value(&mut self, e: &Expr) -> Result<()> {
        if self.assign(e, true)? {
            return Ok(());
        }

        match e {
            Expr::Lit(s) => self.literal(s)?,
            Expr::Int(n) => self.int(*n),
            Expr::Str(s) => self.text(s),
            Expr::Name(n) => match self.reg(n) {
                Some(r) => self.push(&format!("reg:{r}")),
                None => {
                    self.text(n);
                    self.op("GetVariable");
                }
            },
            Expr::Member(o, f) => {
                self.value(o)?;
                self.text(f);
                self.op("GetMember");
            }
            Expr::Index(o, k) => {
                self.value(o)?;
                self.value(k)?;
                self.op("GetMember");
            }
            Expr::Call(f, list) => {
                if !self.call(f, list)? {
                    self.push("undefined");
                }
            }
            Expr::New(f, list) => {
                self.args(list)?;
                match &**f {
                    Expr::Name(n) => {
                        self.text(n);
                        self.op("NewObject");
                    }
                    other => self.method(other, "NewMethod")?,
                }
            }
            Expr::Unary(op, a) => self.unary(op, a)?,
            Expr::Binary(op, a, b) => self.binary(op, a, b)?,
            Expr::Cond(t, a, b) => {
                let (yes, end) = (self.spot(), self.spot());
                let (t, a, b) = match &**t {
                    Expr::Unary("!", inner) => ((**inner).clone(), b, a),
                    Expr::Binary("!=", l, r) => (binary("==", (**l).clone(), (**r).clone()), b, a),
                    Expr::Binary("!==", l, r) => (binary("===", (**l).clone(), (**r).clone()), b, a),
                    _ => ((**t).clone(), a, b),
                };
                self.value(&t)?;
                self.jump("If", yes);
                self.value(b)?;
                self.jump("Jump", end);
                self.mark(yes);
                self.value(a)?;
                self.mark(end);
            }
            Expr::Array(list) => {
                self.args(list)?;
                self.op("InitArray");
            }
            Expr::Object(list) => {
                for (k, v) in list {
                    self.value(k)?;
                    self.value(v)?;
                }

                self.int(list.len() as i64);
                self.op("InitObject");
            }
            Expr::Func(f) => self.function(f)?,
            other => bail!("{} isn't available in ActionScript 2", super::print::text(other)),
        }

        Ok(())
    }

    fn method(&mut self, target: &Expr, op: &str) -> Result<()> {
        match target {
            Expr::Member(o, f) => {
                self.value(o)?;
                self.text(f);
            }
            Expr::Index(o, k) => {
                self.value(o)?;
                self.value(k)?;
            }
            other => {
                self.value(other)?;
                self.push("undefined");
            }
        }

        self.op(op);

        Ok(())
    }

    fn unary(&mut self, op: &str, a: &Expr) -> Result<()> {
        match (op, a) {
            ("-", _) => {
                self.push("0");
                self.value(a)?;
                self.op("Subtract");
            }
            ("~", _) => {
                self.value(a)?;
                self.push("-1");
                self.op("BitXor");
            }
            ("void", _) => {
                self.value(a)?;
                self.op("Pop");
                self.push("undefined");
            }
            ("delete", Expr::Member(o, f)) => {
                self.value(o)?;
                self.text(f);
                self.op("Delete");
            }
            ("delete", Expr::Index(o, k)) => {
                self.value(o)?;
                self.value(k)?;
                self.op("Delete");
            }
            ("delete", Expr::Name(n)) => {
                self.text(n);
                self.op("Delete2");
            }
            ("!", _) => {
                self.value(a)?;
                self.op("Not");
            }
            ("typeof", _) => {
                self.value(a)?;
                self.op("TypeOf");
            }
            _ => bail!("{op} can't be compiled here"),
        }

        Ok(())
    }

    fn binary(&mut self, op: &str, a: &Expr, b: &Expr) -> Result<()> {
        if matches!(op, "&&" | "||") {
            let end = self.spot();
            self.value(a)?;
            self.op("PushDuplicate");
            if op == "&&" {
                self.op("Not");
            }

            self.jump("If", end);
            self.op("Pop");
            self.value(b)?;
            self.mark(end);

            return Ok(());
        }

        self.value(a)?;
        self.value(b)?;
        let old = self.version < 5;
        let list: &[&str] = match op {
            "+" if old => &["Add"],
            "+" => &["Add2"],
            "-" => &["Subtract"],
            "*" => &["Multiply"],
            "/" => &["Divide"],
            "%" => &["Modulo"],
            "&" => &["BitAnd"],
            "|" => &["BitOr"],
            "^" => &["BitXor"],
            "<<" => &["BitLShift"],
            ">>" => &["BitRShift"],
            ">>>" => &["BitURShift"],
            "==" if old => &["Equals"],
            "==" => &["Equals2"],
            "!=" if old => &["Equals", "Not"],
            "!=" => &["Equals2", "Not"],
            "===" => &["StrictEquals"],
            "!==" => &["StrictEquals", "Not"],
            "<" if old => &["Less"],
            "<" => &["Less2"],
            ">=" if old => &["Less", "Not"],
            ">=" => &["Less2", "Not"],
            ">" if self.version < 6 => &["StackSwap", "Less2"],
            ">" => &["Greater"],
            "<=" if self.version < 6 => &["StackSwap", "Less2", "Not"],
            "<=" => &["Greater", "Not"],
            "instanceof" => &["InstanceOf"],
            "add" => &["StringAdd"],
            "eq" => &["StringEquals"],
            "ne" => &["StringEquals", "Not"],
            "lt" => &["StringLess"],
            "ge" => &["StringLess", "Not"],
            "gt" => &["StringGreater"],
            "le" => &["StringGreater", "Not"],
            other => bail!("the {other} operator isn't available in ActionScript 2"),
        };
        list.iter().for_each(|o| self.op(*o));

        Ok(())
    }

    fn each(&mut self, list: &[Expr]) -> Result<()> {
        list.iter().try_for_each(|a| self.value(a))
    }

    fn call(&mut self, f: &Expr, list: &[Expr]) -> Result<bool> {
        if let [x] = list
            && self.casts.has(f)
        {
            self.value(f)?;
            self.value(x)?;
            self.op("CastOp");

            return Ok(true);
        }

        let word = match f {
            Expr::Name(n) => n.as_str(),
            other => {
                self.args(list)?;
                self.method(other, "CallMethod")?;

                return Ok(true);
            }
        };
        if let Some((op, _)) = builtin_value(word).filter(|(_, n)| *n == list.len()) {
            self.each(list)?;
            self.op(op);

            return Ok(true);
        }

        if let Some((op, _)) = builtin_action(word).filter(|(_, n)| *n == list.len()) {
            self.each(list)?;
            self.op(op);

            return Ok(false);
        }

        match (word, list) {
            ("@inc" | "@dec", [x]) => {
                self.value(x)?;
                self.op(match word {
                    "@inc" => "Increment",
                    _ => "Decrement",
                });
            }
            ("eval", [x]) => {
                self.value(x)?;
                self.op("GetVariable");
            }
            ("super", _) => {
                self.args(list)?;
                self.method(f, "CallMethod")?;
            }
            ("ifFrameLoaded", [n]) => self.value(&binary(">=", name("_framesloaded"), n.clone()))?,
            ("getProperty", [t, p]) => {
                self.value(t)?;
                self.prop(p)?;
                self.op("GetProperty");
            }
            _ => return self.movie(word, list),
        }

        Ok(true)
    }

    fn prop(&mut self, p: &Expr) -> Result<()> {
        match prop_index(p) {
            Some(i) => self.int(i as i64),
            None => self.value(p)?,
        }

        Ok(())
    }

    fn movie(&mut self, word: &str, list: &[Expr]) -> Result<bool> {
        match (word, list) {
            ("set", [k, v]) => {
                self.value(k)?;
                self.value(v)?;
                self.op("SetVariable");
            }
            ("setProperty", [t, p, v]) => {
                self.value(t)?;
                self.prop(p)?;
                self.value(v)?;
                self.op("SetProperty");
            }
            ("gotoAndPlay" | "gotoAndStop", [.., at]) => match (word, at) {
                ("gotoAndStop", Expr::Int(n)) if *n > 0 => self.op(format!("GotoFrame {}", n - 1)),
                _ => {
                    self.value(at)?;
                    self.op(format!("GotoFrame2 {}", (word == "gotoAndPlay") as u8));
                }
            },
            ("duplicateMovieClip", [from, to, depth]) => {
                self.value(from)?;
                self.value(to)?;
                let at = match depth {
                    Expr::Int(n) => Expr::Int(n + 16384),
                    Expr::Binary("-", l, r) if **r == Expr::Int(16384) => (**l).clone(),
                    other => binary("+", other.clone(), Expr::Int(16384)),
                };
                self.value(&at)?;
                self.op("CloneSprite");
            }
            ("startDrag", [target, rest @ ..]) => {
                if rest.len() >= 5 {
                    self.each(&rest[1..5])?;
                }

                self.int((rest.len() >= 5) as i64);
                self.value(rest.first().unwrap_or(&lit("false")))?;
                self.value(target)?;
                self.op("StartDrag");
            }
            ("fscommand", [cmd, ..]) => {
                self.value(&match cmd {
                    Expr::Str(s) => Expr::Str(format!("FSCommand:{s}")),
                    other => binary("+", Expr::Str("FSCommand:".into()), other.clone()),
                })?;
                self.value(list.get(1).unwrap_or(&Expr::Str(String::new())))?;
                self.op("GetUrl2 0");
            }
            ("getURL" | "loadMovie" | "loadVariables" | "loadVariablesNum", [url, rest @ ..]) => {
                self.value(url)?;
                self.value(&match (word, rest.first()) {
                    ("loadVariablesNum", Some(Expr::Int(n))) => Expr::Str(format!("_level{n}")),
                    ("loadVariablesNum", Some(n)) => binary("add", Expr::Str("_level".into()), n.clone()),
                    (_, target) => target.cloned().unwrap_or(Expr::Str(String::new())),
                })?;
                let method = match rest.get(1) {
                    Some(Expr::Str(s)) if s.eq_ignore_ascii_case("get") => 1,
                    Some(Expr::Str(s)) if s.eq_ignore_ascii_case("post") => 2,
                    _ => 0,
                };
                let flags = match word {
                    "loadMovie" => 64,
                    "loadVariables" => 192,
                    "loadVariablesNum" => 128,
                    _ => 0,
                };
                self.op(format!("GetUrl2 {}", flags | method));
            }
            ("extends", [child, parent]) => {
                self.value(child)?;
                self.value(parent)?;
                self.op("Extends");
            }
            ("implements", [class, rest @ ..]) => {
                self.args(rest)?;
                self.value(class)?;
                self.op("ImplementsOp");
            }
            _ => {
                self.args(list)?;
                self.text(word);
                self.op("CallFunction");

                return Ok(true);
            }
        }

        Ok(false)
    }

    fn function(&mut self, f: &Function) -> Result<()> {
        let names: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
        let regs = match self.version {
            ..=5 => BTreeSet::new(),
            _ => registers(&f.body, &names, 250),
        };
        let spare = (0..=255).find(|r| !regs.contains(r)).unwrap_or(0);
        let count = regs.last().copied().unwrap_or(0).max(spare) + 1;
        let head = match regs.is_empty() {
            true => format!("DefineFunction {}", quote(&f.name)),
            false => format!("DefineFunction2 {} regs:{count} flags:0", quote(&f.name)),
        };
        let lead = match regs.is_empty() {
            true => " ",
            false => " reg:0 ",
        };
        let params: String = names.iter().map(|p| format!("{lead}{}", quote(p))).collect();
        self.op(format!("{head}{params} {{"));
        let outer = (std::mem::take(&mut self.holds), std::mem::replace(&mut self.regs, regs), std::mem::replace(&mut self.spare, spare));
        let done = self.body(&f.body);
        (self.holds, self.regs, self.spare) = outer;
        done?;
        self.op("}");

        Ok(())
    }

    fn body(&mut self, list: &[Stmt]) -> Result<()> {
        list.iter().try_for_each(|s| self.stmt(s))
    }

    fn drain(&mut self) {
        let top = self.spot();
        self.mark(top);
        self.push("null");
        self.op("Equals2");
        self.op("Not");
        self.jump("If", top);
    }

    fn leave(&mut self, label: &Label, again: bool) -> Result<()> {
        let at = self.holds.iter().rposition(|h| match label {
            Some(_) => h.label == *label,
            None => h.again.is_some() || (!again && h.label.is_none()),
        });
        let at = at.ok_or_else(|| anyhow!("break or continue outside of a loop"))?;
        let crossed = self.holds[at + 1..].iter().filter(|h| h.drains).count();
        (0..crossed).for_each(|_| self.drain());
        let to = match again {
            true => self.holds[at].again.ok_or_else(|| anyhow!("continue needs a loop"))?,
            false => self.holds[at].out,
        };
        self.jump("Jump", to);

        Ok(())
    }

    fn looped(&mut self, label: &Label, out: usize, again: usize, drains: bool, body: &[Stmt]) -> Result<()> {
        self.holds.push(Hold { label: *label, out, again: Some(again), drains });
        let done = self.body(body);
        self.holds.pop();

        done
    }

    fn unless(&mut self, test: &Expr, to: usize) -> Result<()> {
        match test {
            Expr::Lit(s) if s == "true" => return Ok(()),
            Expr::Unary("!", inner) => self.value(inner)?,
            other => {
                self.value(other)?;
                self.op("Not");
            }
        }

        self.jump("If", to);

        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> Result<()> {
        match s {
            Stmt::Expr(e) => self.discard(e)?,
            Stmt::Var(n, _, v) if self.reg(n).is_some() => {
                if let Some(v) = v {
                    self.set(&name(n.clone()), v, false)?;
                }
            }
            Stmt::Var(n, _, v) => {
                self.text(n);
                if let Some(v) = v {
                    self.value(v)?;
                }

                self.op(match v {
                    Some(_) => "DefineLocal",
                    None => "DefineLocal2",
                });
            }
            Stmt::If(t, yes, no) => {
                let (mut other, end) = (self.spot(), self.spot());
                self.unless(t, other)?;
                let mut from = self.lines.len();
                for s in yes {
                    self.stmt(s)?;
                    let size: usize = self.lines[from..].iter().map(String::len).sum();
                    if size > 24000 {
                        other = self.relay(other);
                        from = self.lines.len();
                    }
                }

                if !no.is_empty() {
                    self.jump("Jump", end);
                }

                self.mark(other);
                self.body(no)?;
                self.mark(end);
            }
            Stmt::While(l, t, body) => {
                let (top, end) = (self.spot(), self.spot());
                self.mark(top);
                self.unless(t, end)?;
                self.looped(l, end, top, false, body)?;
                self.jump("Jump", top);
                self.mark(end);
            }
            Stmt::DoWhile(l, t, body) => {
                let (top, next, end) = (self.spot(), self.spot(), self.spot());
                self.mark(top);
                self.looped(l, end, next, false, body)?;
                self.mark(next);
                self.value(t)?;
                self.jump("If", top);
                self.mark(end);
            }
            Stmt::For(l, init, t, steps, body) => {
                let (top, next, end) = (self.spot(), self.spot(), self.spot());
                self.body(init)?;
                self.mark(top);
                self.unless(t, end)?;
                self.looped(l, end, next, false, body)?;
                self.mark(next);
                steps.iter().try_for_each(|e| self.discard(e))?;
                self.jump("Jump", top);
                self.mark(end);
            }
            Stmt::ForIn { each: true, .. } => bail!("for each isn't available in ActionScript 2"),
            Stmt::ForIn { label, declare, key, obj, body, .. } => self.for_in(label, *declare, key, obj, body)?,
            Stmt::Switch(l, on, cases) => self.switch(l, on, cases)?,
            Stmt::Try(body, catches, last) => {
                self.op("Try {");
                self.body(body)?;
                if !catches.is_empty() {
                    self.catches(catches)?;
                }

                if let Some(f) = last {
                    self.op("} Finally {");
                    self.body(f)?;
                }

                self.op("}");
            }
            Stmt::With(Expr::Call(f, list), body) if **f == name("tellTarget") && list.len() == 1 => {
                self.value(&list[0])?;
                self.op("SetTarget2");
                self.body(body)?;
                self.op("SetTarget \"\"");
            }
            Stmt::With(e, body) => {
                self.value(e)?;
                self.op("With {");
                self.body(body)?;
                self.op("}");
            }
            Stmt::Return(v) => {
                let open = self.holds.iter().filter(|h| h.drains).count();
                (0..open).for_each(|_| self.drain());
                self.value(v.as_ref().unwrap_or(&lit("undefined")))?;
                self.op("Return");
            }
            Stmt::Throw(e) => {
                self.value(e)?;
                self.op("Throw");
            }
            Stmt::Break(l) => self.leave(l, false)?,
            Stmt::Continue(l) => self.leave(l, true)?,
            Stmt::Labeled(n, body) => {
                let end = self.spot();
                self.holds.push(Hold { label: Some(*n), out: end, again: None, drains: false });
                let done = self.body(body);
                self.holds.pop();
                done?;
                self.mark(end);
            }
            Stmt::Func(f) => self.function(f)?,
            Stmt::Comment(_) => {}
        }

        Ok(())
    }

    fn catches(&mut self, list: &[Catch]) -> Result<()> {
        if let [Catch { name: n, kind: None, body }] = list {
            let var = match self.reg(n) {
                Some(r) => format!("reg:{r}"),
                None => quote(n),
            };
            self.op(format!("}} Catch {var} {{"));

            return self.body(body);
        }

        let from = format!("reg:{}", self.spare);
        self.op(format!("}} Catch {from} {{"));
        let end = self.spot();
        for c in list {
            let next = self.spot();
            if let Some(k) = &c.kind {
                self.value(&path_of(k))?;
                self.push(&from);
                self.op("CastOp");
                self.push("null");
                self.op("Equals2");
                self.jump("If", next);
            }

            self.key(true, &name(c.name.clone()))?;
            self.body(&c.body)?;
            self.jump("Jump", end);
            self.mark(next);
        }

        self.push(&from);
        self.op("Throw");
        self.mark(end);

        Ok(())
    }

    fn discard(&mut self, e: &Expr) -> Result<()> {
        if self.assign(e, false)? {
            return Ok(());
        }

        if let Expr::Call(f, list) = e {
            if self.call(f, list)? {
                self.op("Pop");
            }

            return Ok(());
        }

        self.value(e)?;
        self.op("Pop");

        Ok(())
    }

    fn key(&mut self, declare: bool, key: &Expr) -> Result<()> {
        let from = format!("reg:{}", self.spare);
        let op = match (declare, key) {
            (_, Expr::Name(n)) if self.reg(n).is_some() => {
                let to = self.reg(n).unwrap_or_default();
                self.push(&from);
                self.op(format!("StoreRegister {to}"));

                "Pop"
            }
            (true, Expr::Name(n)) => {
                self.text(n);
                self.push(&from);

                "DefineLocal"
            }
            _ => {
                let op = self.slot(key)?;
                self.push(&from);

                op
            }
        };
        self.op(op);

        Ok(())
    }

    fn for_in(&mut self, label: &Label, declare: bool, key: &Expr, obj: &Expr, body: &[Stmt]) -> Result<()> {
        let (top, cut, end) = (self.spot(), self.spot(), self.spot());
        self.value(obj)?;
        self.op("Enumerate2");
        self.mark(top);
        self.op(format!("StoreRegister {}", self.spare));
        self.push("null");
        self.op("Equals2");
        self.jump("If", end);
        self.key(declare, key)?;
        self.looped(label, cut, top, true, body)?;
        self.jump("Jump", top);
        self.mark(cut);
        self.drain();
        self.mark(end);

        Ok(())
    }

    fn switch(&mut self, label: &Label, on: &Expr, cases: &[Case]) -> Result<()> {
        let end = self.spot();
        let spots: Vec<usize> = cases.iter().map(|_| self.spot()).collect();
        self.value(on)?;
        self.op(format!("StoreRegister {}", self.spare));
        let mut first = true;
        for (c, at) in cases.iter().zip(&spots) {
            for t in c.tests.iter().flatten() {
                if !std::mem::take(&mut first) {
                    self.push(&format!("reg:{}", self.spare));
                }

                self.value(t)?;
                self.op("StrictEquals");
                self.jump("If", *at);
            }
        }

        if first {
            self.op("Pop");
        }

        let other = cases.iter().position(|c| c.tests.contains(&None)).map(|i| spots[i]).unwrap_or(end);
        self.jump("Jump", other);
        self.holds.push(Hold { label: *label, out: end, again: None, drains: false });
        for (c, at) in cases.iter().zip(&spots) {
            self.mark(*at);
            let done = self.body(&c.body);
            if done.is_err() {
                self.holds.pop();

                return done;
            }
        }

        self.holds.pop();
        self.mark(end);

        Ok(())
    }
}

fn op_of(op: &str) -> &'static str {
    match op {
        "+=" => "+",
        "-=" => "-",
        "*=" => "*",
        "/=" => "/",
        "%=" => "%",
        "&=" => "&",
        "|=" => "|",
        "^=" => "^",
        "<<=" => "<<",
        ">>=" => ">>",
        _ => ">>>",
    }
}

fn path_of(p: &str) -> Expr {
    let mut parts = p.split('.');
    let first = name(parts.next().unwrap_or_default());

    parts.fold(first, member)
}

fn class_code(c: &ClassSrc) -> Vec<Stmt> {
    let full = path_of(&format!("_global.{}", c.path));
    let mut out = Vec::new();
    let parts: Vec<&str> = c.path.split('.').collect();
    for i in 1..parts.len() {
        let p = path_of(&format!("_global.{}", parts[..i].join(".")));
        out.push(Stmt::If(unary("!", p.clone()), vec![Stmt::Expr(assign(p, Expr::New(Box::new(name("Object")), vec![])))], vec![]));
    }

    let (class, proto) = (name("_loc1_"), name("_loc2_"));
    let short = parts.last().copied().unwrap_or_default();
    let ctor = c.members.iter().find_map(|m| match m {
        MemberSrc::Method { func, role: Role::Plain, stat: false, .. } if func.name == short => Some(Function { name: String::new(), ..func.clone() }),
        _ => None,
    });
    let ctor = ctor.unwrap_or_else(|| match &c.parent {
        Some(_) => Function { body: vec![Stmt::Expr(call(member(name("super"), "apply"), vec![name("this"), name("arguments")]))], ..Default::default() },
        None => Function::default(),
    });
    let mut inner = vec![Stmt::Var("_loc1_".into(), None, Some(assign(full.clone(), Expr::Func(Box::new(ctor)))))];
    if let Some(p) = &c.parent {
        inner.push(Stmt::Expr(call(name("extends"), vec![full.clone(), path_of(p)])));
    }

    inner.push(Stmt::Var("_loc2_".into(), None, Some(member(class.clone(), "prototype"))));
    if !c.interfaces.is_empty() {
        let mut list = vec![full.clone()];
        list.extend(c.interfaces.iter().map(|i| path_of(i)));
        inner.push(Stmt::Expr(call(name("implements"), list)));
    }

    let mut props: Vec<(String, bool, [Option<Expr>; 2])> = Vec::new();
    for m in &c.members {
        match m {
            MemberSrc::Method { func, role: Role::Plain, stat, .. } if *stat || func.name != short => {
                let to = match stat {
                    true => class.clone(),
                    false => proto.clone(),
                };
                let f = Function { name: String::new(), ..func.clone() };
                inner.push(Stmt::Expr(assign(member(to, func.name.clone()), Expr::Func(Box::new(f)))));
            }
            MemberSrc::Method { func, role, stat, .. } if *role != Role::Plain => {
                let to = match stat {
                    true => class.clone(),
                    false => proto.clone(),
                };
                let (word, slot) = match role {
                    Role::Getter => ("__get__", 0),
                    _ => ("__set__", 1),
                };
                let at = member(to, format!("{word}{}", func.name));
                let f = Function { name: String::new(), ..func.clone() };
                inner.push(Stmt::Expr(assign(at.clone(), Expr::Func(Box::new(f)))));
                let known = props.iter().position(|(n, s, _)| *n == func.name && s == stat).unwrap_or_else(|| {
                    props.push((func.name.clone(), *stat, [None, None]));

                    props.len() - 1
                });
                props[known].2[slot] = Some(at);
            }
            MemberSrc::Field { name: n, stat, value: Some(v), .. } => {
                let to = match stat {
                    true => class.clone(),
                    false => proto.clone(),
                };
                inner.push(Stmt::Expr(assign(member(to, n.clone()), v.clone())));
            }
            _ => {}
        }
    }

    for (n, stat, pair) in props {
        let to = match stat {
            true => class.clone(),
            false => proto.clone(),
        };
        let blank = || Expr::Func(Box::default());
        let [g, s] = pair.map(|p| p.unwrap_or_else(blank));
        inner.push(Stmt::Expr(call(member(to, "addProperty"), vec![Expr::Str(n), g, s])));
    }

    inner.extend(c.setup.iter().cloned());
    inner.push(Stmt::Expr(call(name("ASSetPropFlags"), vec![member(full.clone(), "prototype"), lit("null"), Expr::Int(1)])));
    out.push(Stmt::If(unary("!", full), inner, vec![]));

    out
}

fn expand(src: &mut Source) {
    let map: Vec<(String, String)> = src.imports.iter().filter_map(|i| i.rsplit_once('.').map(|(_, s)| (s.to_string(), i.clone()))).filter(|(s, _)| is_ident(s)).collect();
    if map.is_empty() {
        return;
    }

    let mut fix = |e: &mut Expr| {
        if let Expr::Name(n) = e
            && let Some((_, full)) = map.iter().find(|(s, _)| s == n)
        {
            *e = path_of(full);
        }
    };
    super::ast::walk_exprs(&mut src.body, &mut fix);
    src.events.iter_mut().for_each(|(_, b)| super::ast::walk_exprs(b, &mut fix));
    for c in &mut src.classes {
        for p in c.parent.iter_mut().chain(&mut c.interfaces) {
            if let Some((_, full)) = map.iter().find(|(s, _)| s == p) {
                *p = full.clone();
            }
        }

        super::ast::walk_exprs(&mut c.setup, &mut fix);
        for m in &mut c.members {
            match m {
                MemberSrc::Method { func, .. } => super::ast::walk_exprs(&mut func.body, &mut fix),
                MemberSrc::Field { value: Some(v), .. } => v.walk(&mut fix),
                _ => {}
            }
        }
    }
}

pub fn compile(version: u8, source: &str) -> Result<Vec<u8>> {
    compile_with(version, source, Casts::default())
}

pub fn compile_with(version: u8, source: &str, mut casts: Casts) -> Result<Vec<u8>> {
    let mut src = parse(source)?;
    expand(&mut src);
    casts.learn(&mut src);
    let mut body = std::mem::take(&mut src.body);
    src.classes.iter().for_each(|c| body.extend(class_code(c)));
    match src.events.len() {
        0 => {}
        1 if body.is_empty() => body = src.events.remove(0).1,
        _ => bail!("keep exactly one event handler here"),
    }

    let regs = match version {
        ..=4 => BTreeSet::new(),
        _ => registers(&body, &[], 4),
    };
    let spare = (0..4).find(|r| !regs.contains(r)).unwrap_or(0);
    let mut g = Gen { casts, version, lines: Vec::new(), count: 0, holds: Vec::new(), pool: Vec::new(), regs, spare };
    g.body(&body)?;
    let size: usize = g.pool.iter().map(|s| s.len() + 1).sum();
    let mut text = String::new();
    if version >= 5 && !g.pool.is_empty() && size < 60000 {
        let list: Vec<String> = g.pool.iter().map(|s| quote(s)).collect();
        text = format!("ConstantPool {}\n", list.join(" "));
    }

    text.push_str(&g.lines.join("\n"));
    text.push_str("\nEnd\n");

    pcode2::assemble(version, &text)
}
