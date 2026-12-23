use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};

use swf::avm1::types::{Action, CatchVar, FunctionFlags, SendVarsMethod, Value};
use swf::{Encoding, SwfStr};

use super::ast::{Catch, Expr, Function, Param, Stmt, assign, binary, call, lit, member, name, unary, undup};
use super::flow::{Block, Graph, Term};
use super::print::{is_ident, number};
use super::tidy;

pub const PROPS: [&str; 22] = [
    "_x", "_y", "_xscale", "_yscale", "_currentframe", "_totalframes", "_alpha", "_visible", "_width", "_height", "_rotation", "_target", "_framesloaded", "_name", "_droptarget", "_url", "_highquality", "_focusrect", "_soundbuftime",
    "_quality", "_xmouse", "_ymouse",
];

pub struct Avm1 {
    encoding: &'static Encoding,
    ids: Cell<u32>,
}

struct Scope {
    pool: Vec<String>,
    regs: HashMap<u8, String>,
}

struct Op<'a> {
    at: usize,
    next: usize,
    action: Action<'a>,
}

fn decode(data: &[u8]) -> Vec<Op<'_>> {
    let mut reader = swf::avm1::read::Reader::new(data);
    let mut out = Vec::new();
    while !reader.get_ref().is_empty() {
        let at = data.len() - reader.get_ref().len();
        let action = match reader.read_action() {
            Ok(a) => a,
            Err(_) => break,
        };
        let next = data.len() - reader.get_ref().len();
        let stop = action == Action::End || next <= at;
        out.push(Op { at, next, action });
        if stop {
            break;
        }
    }

    out
}

fn skip_target(ops: &[Op], i: usize, skip: u8) -> usize {
    ops.get(i + skip as usize + 1).map(|o| o.at).unwrap_or(usize::MAX)
}

fn jump_to(op: &Op, offset: i16) -> usize {
    op.next.wrapping_add_signed(offset as isize)
}

fn reg_name(scope: &Scope, r: u8) -> String {
    scope.regs.get(&r).cloned().unwrap_or_else(|| format!("_loc{r}_"))
}

fn field(obj: Expr, key: Expr) -> Expr {
    match key {
        Expr::Str(s) if is_ident(&s) => member(obj, s),
        other => Expr::Index(Box::new(obj), Box::new(other)),
    }
}

fn variable(key: Expr) -> Expr {
    match key {
        Expr::Str(s) if is_ident(&s) => name(s),
        other => call(name("eval"), vec![other]),
    }
}

fn count_of(e: Expr) -> usize {
    match e {
        Expr::Int(n) => n.clamp(0, 4096) as usize,
        Expr::Lit(s) => s.parse::<f64>().unwrap_or(0.0).clamp(0.0, 4096.0) as usize,
        _ => 0,
    }
}

fn take(b: &mut Block) -> Expr {
    undup(b.pop())
}

fn take_args(b: &mut Block) -> Vec<Expr> {
    let n = count_of(take(b));

    (0..n).map(|_| take(b)).collect()
}

fn simple_call(f: &str, args: Vec<Expr>) -> Expr {
    call(name(f), args)
}

fn push_binary(b: &mut Block, op: &'static str) {
    let r = take(b);
    let l = take(b);
    b.out.push(binary(op, l, r));
}

fn push_call(b: &mut Block, f: &str, n: usize) {
    let mut args: Vec<Expr> = (0..n).map(|_| take(b)).collect();
    args.reverse();
    b.out.push(simple_call(f, args));
}

// Add2 joins strings, so `x = x + 1` must not come back as `x++`, which only counts. Its 1 stays text, which never folds into ++.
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

fn store(b: &mut Block, target: Expr, value: Expr) {
    if let (Some(top), Expr::Binary(op @ ("+" | "-"), l, r)) = (b.out.last_mut(), &value)
        && undup(top.clone()) == target
        && **l == target
        && **r == Expr::Int(1)
    {
        let post = match *op {
            "+" => "++",
            _ => "--",
        };
        *top = Expr::Post(Box::new(target), post);
        return;
    }

    b.stmts.push(Stmt::Expr(assign(target, value)));
}

fn is_undefined(e: &Expr) -> bool {
    matches!(e, Expr::Lit(s) if s == "undefined") || matches!(e, Expr::Str(s) if s.is_empty())
}

fn invoke(target: Expr, key: Expr) -> Expr {
    match is_undefined(&key) {
        true => target,
        false => field(target, key),
    }
}

impl Avm1 {
    pub fn new(version: u8) -> Avm1 {
        Avm1 { encoding: SwfStr::encoding_for_version(version), ids: Cell::new(0) }
    }

    fn str(&self, s: &SwfStr) -> String {
        s.to_string_lossy(self.encoding)
    }

    pub fn decompile(&self, data: &[u8]) -> Vec<Stmt> {
        let mut scope = Scope { pool: Vec::new(), regs: HashMap::new() };
        let mut body = self.code(data, &mut scope);
        finish(&mut body, &[]);

        body
    }

    fn code(&self, data: &[u8], scope: &mut Scope) -> Vec<Stmt> {
        let ops = decode(data);
        if ops.is_empty() {
            return Vec::new();
        }

        let known: BTreeSet<usize> = ops.iter().map(|o| o.at).collect();
        let mut leaders = BTreeSet::from([0]);
        for (i, op) in ops.iter().enumerate() {
            let target = match &op.action {
                Action::If(j) => jump_to(op, j.offset),
                Action::Jump(j) => jump_to(op, j.offset),
                Action::WaitForFrame(w) => skip_target(&ops, i, w.num_actions_to_skip),
                Action::WaitForFrame2(w) => skip_target(&ops, i, w.num_actions_to_skip),
                Action::Return | Action::Throw => op.next,
                _ => continue,
            };
            leaders.extend([target, op.next].iter().filter(|t| known.contains(t)));
        }

        let index: HashMap<usize, usize> = leaders.iter().enumerate().map(|(i, at)| (*at, i)).collect();
        let exit = leaders.len();
        let block_of = |at: usize| index.get(&at).copied().unwrap_or(exit);
        let mut blocks: Vec<Block> = vec![Block::default(); exit + 1];
        let mut cur = 0;
        for (i, op) in ops.iter().enumerate() {
            cur = index.get(&op.at).copied().unwrap_or(cur);
            let b = &mut blocks[cur];
            b.term = Term::Goto(block_of(op.next));
            match &op.action {
                Action::Jump(j) => b.term = Term::Goto(block_of(jump_to(op, j.offset))),
                Action::If(j) => {
                    let test = b.pop();
                    b.term = branch(test, block_of(jump_to(op, j.offset)), block_of(op.next));
                }
                Action::WaitForFrame(w) => {
                    let test = simple_call("ifFrameLoaded", vec![Expr::Int(w.frame as i64 + 1)]);
                    b.term = Term::Cond(test, block_of(op.next), block_of(skip_target(&ops, i, w.num_actions_to_skip)));
                }
                Action::WaitForFrame2(w) => {
                    let test = simple_call("ifFrameLoaded", vec![take(b)]);
                    b.term = Term::Cond(test, block_of(op.next), block_of(skip_target(&ops, i, w.num_actions_to_skip)));
                }
                Action::Return => b.term = Term::Return(Some(take(b))),
                Action::Throw => b.term = Term::Throw(take(b)),
                Action::End => b.term = Term::Goto(exit),
                other => self.exec(b, other, scope),
            }
        }

        let mut g = Graph::new(blocks);
        unwind_loops(&mut g);
        g.reduce();
        find_for_in(&mut g);
        find_switches(&mut g);
        g.reduce();
        g.settle();
        g.reduce();

        g.structure()
    }

    fn value(&self, v: Value, scope: &Scope) -> Expr {
        match v {
            Value::Undefined | Value::Invalid { .. } => lit("undefined"),
            Value::Null => lit("null"),
            Value::Bool(b) => lit(b.to_string()),
            Value::Int(n) => Expr::Int(n as i64),
            Value::Float(f) => double(f as f64, number(f as f64)),
            Value::Double(d) => double(d, number(d)),
            Value::Str(s) => Expr::Str(self.str(s)),
            Value::Register(r) => name(reg_name(scope, r)),
            Value::ConstantPool(i) => Expr::Str(scope.pool.get(i as usize).cloned().unwrap_or_else(|| format!("const_{i}"))),
        }
    }

    fn push(&self, b: &mut Block, v: Value, scope: &Scope) {
        let is_reg = matches!(v, Value::Register(0));
        let e = self.value(v, scope);
        let reuse = match b.stmts.last() {
            Some(Stmt::Expr(Expr::Assign("=", _, inner))) if is_reg => matches!(&**inner, Expr::Assign("=", r, _) if **r == e),
            _ => false,
        };
        if !reuse {
            b.out.push(e);
            return;
        }

        if let Some(Stmt::Expr(Expr::Assign(_, to, inner))) = b.stmts.pop()
            && let Expr::Assign(_, _, value) = *inner
        {
            b.out.push(Expr::Assign("=", to, value));
        }
    }

    fn function(&self, fname: &SwfStr, params: Vec<String>, data: &[u8], regs: HashMap<u8, String>, scope: &Scope) -> Function {
        let names = params.clone();
        let mut inner = Scope { pool: scope.pool.clone(), regs };
        let mut body = self.code(data, &mut inner);
        finish(&mut body, &names);

        Function { name: self.str(fname), params: params.into_iter().map(|n| Param { name: n, ..Default::default() }).collect(), ret: None, body }
    }

    fn place_function(&self, b: &mut Block, f: Function) {
        match f.name.is_empty() {
            true => b.out.push(Expr::Func(Box::new(f))),
            false => b.stmts.push(Stmt::Func(f)),
        }
    }

    fn exec(&self, b: &mut Block, action: &Action, scope: &mut Scope) {
        match action {
            Action::Push(values) => {
                for v in values.clone().flatten() {
                    self.push(b, v, scope);
                }
            }
            Action::Pop => {
                let e = b.pop();
                if let Expr::Assign("=", to, v) = &e
                    && matches!(**to, Expr::Name(_))
                    && let Some(top) = b.out.last_mut()
                    && undup(top.clone()) == **to
                    && let Expr::Binary(op @ ("+" | "-"), l, r) = &**v
                    && *l == *to
                    && **r == Expr::Int(1)
                {
                    let post = match *op {
                        "+" => "++",
                        _ => "--",
                    };
                    *top = Expr::Post(to.clone(), post);
                    return;
                }

                if !e.silent_pop() {
                    b.stmts.push(Stmt::Expr(e));
                }
            }
            Action::ConstantPool(list) => scope.pool = list.clone().flatten().map(|s| self.str(s)).collect(),
            Action::PushDuplicate => {
                let e = undup(b.pop());
                self.ids.set(self.ids.get() + 1);
                let copy = Expr::Dup(self.ids.get(), Box::new(e));
                b.out.push(copy.clone());
                b.out.push(copy);
            }
            Action::StackSwap => {
                let x = b.pop();
                let y = b.pop();
                b.out.push(x);
                b.out.push(y);
            }
            Action::StoreRegister(r) => {
                let e = take(b);
                b.out.push(assign(name(reg_name(scope, r.register)), e));
            }
            Action::DefineFunction(f) => {
                let params = f.params.iter().map(|p| self.str(p)).collect();
                let func = self.function(f.name, params, f.actions, HashMap::new(), scope);
                self.place_function(b, func);
            }
            Action::DefineFunction2(f) => {
                let mut regs = preloads(f.flags);
                for p in &f.params {
                    if let Some(r) = p.register_index {
                        regs.insert(r.get(), self.str(p.name));
                    }
                }

                let params = f.params.iter().map(|p| self.str(p.name)).collect();
                let func = self.function(f.name, params, f.actions, regs, scope);
                self.place_function(b, func);
            }
            Action::With(w) => {
                let target = take(b);
                let body = self.code(w.actions, scope);
                b.stmts.push(Stmt::With(target, body));
            }
            Action::Try(t) => {
                let body = self.code(t.try_body, scope);
                let catches = t.catch_body.iter().map(|(var, data)| {
                    let n = match var {
                        CatchVar::Var(s) => self.str(s),
                        CatchVar::Register(r) => reg_name(scope, *r),
                    };

                    Catch { name: n, kind: None, body: self.code(data, scope) }
                }).collect();
                let last = t.finally_body.map(|d| self.code(d, scope));
                b.stmts.push(Stmt::Try(body, catches, last));
            }
            other => self.plain(b, other),
        }
    }

    fn plain(&self, b: &mut Block, action: &Action) {
        match action {
            Action::Add => push_binary(b, "+"),
            Action::Add2 => push_add(b),
            Action::Subtract => push_binary(b, "-"),
            Action::Multiply => push_binary(b, "*"),
            Action::Divide => push_binary(b, "/"),
            Action::Modulo => push_binary(b, "%"),
            Action::BitAnd => push_binary(b, "&"),
            Action::BitOr => push_binary(b, "|"),
            Action::BitXor => push_binary(b, "^"),
            Action::BitLShift => push_binary(b, "<<"),
            Action::BitRShift => push_binary(b, ">>"),
            Action::BitURShift => push_binary(b, ">>>"),
            Action::Equals | Action::Equals2 => push_binary(b, "=="),
            Action::StrictEquals => push_binary(b, "==="),
            Action::Less | Action::Less2 => push_binary(b, "<"),
            Action::Greater => push_binary(b, ">"),
            Action::And => push_binary(b, "&&"),
            Action::Or => push_binary(b, "||"),
            Action::StringAdd => push_binary(b, "add"),
            Action::StringEquals => push_binary(b, "eq"),
            Action::StringLess => push_binary(b, "lt"),
            Action::StringGreater => push_binary(b, "gt"),
            Action::InstanceOf => push_binary(b, "instanceof"),
            Action::Not => {
                let e = b.pop();
                b.out.push(unary("!", e));
            }
            Action::TypeOf => {
                let e = take(b);
                b.out.push(unary("typeof", e));
            }
            Action::Increment => nudge(b, "+"),
            Action::Decrement => nudge(b, "-"),
            Action::ToNumber => push_call(b, "Number", 1),
            Action::ToString => push_call(b, "String", 1),
            Action::ToInteger => push_call(b, "int", 1),
            Action::CharToAscii => push_call(b, "ord", 1),
            Action::AsciiToChar => push_call(b, "chr", 1),
            Action::MBCharToAscii => push_call(b, "mbord", 1),
            Action::MBAsciiToChar => push_call(b, "mbchr", 1),
            Action::StringLength => push_call(b, "length", 1),
            Action::MBStringLength => push_call(b, "mblength", 1),
            Action::StringExtract => push_call(b, "substring", 3),
            Action::MBStringExtract => push_call(b, "mbsubstring", 3),
            Action::RandomNumber => push_call(b, "random", 1),
            Action::TargetPath => push_call(b, "targetPath", 1),
            Action::GetTime => push_call(b, "getTimer", 0),
            Action::GetVariable => {
                let e = variable(take(b));
                b.out.push(e);
            }
            Action::SetVariable => {
                let v = take(b);
                let key = take(b);
                match key {
                    Expr::Str(s) if is_ident(&s) => store(b, name(s), v),
                    other => b.stmts.push(Stmt::Expr(simple_call("set", vec![other, v]))),
                }
            }
            Action::DefineLocal => {
                let v = take(b);
                match take(b) {
                    Expr::Str(s) if is_ident(&s) => b.stmts.push(Stmt::Var(s, None, Some(v))),
                    other => b.stmts.push(Stmt::Expr(simple_call("@local", vec![other, v]))),
                }
            }
            Action::DefineLocal2 => match take(b) {
                Expr::Str(s) if is_ident(&s) => b.stmts.push(Stmt::Var(s, None, None)),
                other => b.stmts.push(Stmt::Expr(simple_call("@local", vec![other, lit("undefined")]))),
            },
            Action::GetMember => {
                let key = take(b);
                let obj = take(b);
                b.out.push(field(obj, key));
            }
            Action::SetMember => {
                let v = take(b);
                let key = take(b);
                let obj = take(b);
                store(b, field(obj, key), v);
            }
            Action::Delete => {
                let key = take(b);
                let obj = take(b);
                b.out.push(unary("delete", field(obj, key)));
            }
            Action::Delete2 => {
                let e = variable(take(b));
                b.out.push(unary("delete", e));
            }
            Action::CallFunction => {
                let f = variable(take(b));
                let args = take_args(b);
                b.out.push(call(f, args));
            }
            Action::CallMethod => {
                let key = take(b);
                let obj = take(b);
                let args = take_args(b);
                b.out.push(call(invoke(obj, key), args));
            }
            Action::NewObject => {
                let f = match take(b) {
                    Expr::Str(s) => name(s),
                    other => other,
                };
                let args = take_args(b);
                b.out.push(Expr::New(Box::new(f), args));
            }
            Action::NewMethod => {
                let key = take(b);
                let obj = take(b);
                let args = take_args(b);
                b.out.push(Expr::New(Box::new(invoke(obj, key)), args));
            }
            Action::InitArray => {
                let items = take_args(b);
                b.out.push(Expr::Array(items));
            }
            Action::InitObject => {
                let n = count_of(take(b));
                let mut items: Vec<(Expr, Expr)> = (0..n).map(|_| {
                    let v = take(b);

                    (take(b), v)
                }).collect();
                items.reverse();
                b.out.push(Expr::Object(items));
            }
            Action::Enumerate => {
                let e = variable(take(b));
                b.out.push(Expr::Keys(Box::new(e)));
            }
            Action::Enumerate2 => {
                let e = take(b);
                b.out.push(Expr::Keys(Box::new(e)));
            }
            Action::Extends => {
                let parent = take(b);
                let child = take(b);
                b.stmts.push(Stmt::Expr(simple_call("extends", vec![child, parent])));
            }
            Action::ImplementsOp => {
                let class = take(b);
                let mut args = vec![class];
                args.extend(take_args(b));
                b.stmts.push(Stmt::Expr(simple_call("implements", args)));
            }
            Action::CastOp => {
                let obj = take(b);
                let kind = take(b);
                b.out.push(Expr::Cast(Box::new(kind), Box::new(obj)));
            }
            Action::GetProperty => {
                let prop = prop_name(take(b));
                let e = match take(b) {
                    Expr::Str(s) if s.is_empty() => prop,
                    target => simple_call("getProperty", vec![target, prop]),
                };
                b.out.push(e);
            }
            Action::SetProperty => {
                let v = take(b);
                let prop = prop_name(take(b));
                let e = match take(b) {
                    Expr::Str(s) if s.is_empty() => assign(prop, v),
                    target => simple_call("setProperty", vec![target, prop, v]),
                };
                b.stmts.push(Stmt::Expr(e));
            }
            other => self.movie(b, other),
        }
    }

    fn movie(&self, b: &mut Block, action: &Action) {
        let e = match action {
            Action::Play => simple_call("play", vec![]),
            Action::Stop => simple_call("stop", vec![]),
            Action::NextFrame => simple_call("nextFrame", vec![]),
            Action::PreviousFrame => simple_call("prevFrame", vec![]),
            Action::StopSounds => simple_call("stopAllSounds", vec![]),
            Action::ToggleQuality => simple_call("toggleHighQuality", vec![]),
            Action::EndDrag => simple_call("stopDrag", vec![]),
            Action::GotoFrame(f) => simple_call("gotoAndStop", vec![Expr::Int(f.frame as i64 + 1)]),
            Action::GotoLabel(l) => simple_call("gotoAndStop", vec![Expr::Str(self.str(l.label))]),
            Action::GotoFrame2(f) => {
                let word = match f.set_playing {
                    true => "gotoAndPlay",
                    false => "gotoAndStop",
                };
                let mut at = take(b);
                if f.scene_offset > 0 {
                    at = binary("+", at, Expr::Int(f.scene_offset as i64));
                }

                simple_call(word, vec![at])
            }
            Action::Trace => simple_call("trace", vec![take(b)]),
            Action::Call => simple_call("call", vec![take(b)]),
            Action::RemoveSprite => simple_call("removeMovieClip", vec![take(b)]),
            Action::CloneSprite => {
                let depth = match take(b) {
                    Expr::Int(n) => Expr::Int(n - 16384),
                    Expr::Binary("+", l, r) if *l == Expr::Int(16384) => *r,
                    Expr::Binary("+", l, r) if *r == Expr::Int(16384) => *l,
                    other => binary("-", other, Expr::Int(16384)),
                };
                let to = take(b);
                let from = take(b);

                simple_call("duplicateMovieClip", vec![from, to, depth])
            }
            Action::SetTarget(t) => simple_call("tellTarget", vec![Expr::Str(self.str(t.target))]),
            Action::SetTarget2 => simple_call("tellTarget", vec![take(b)]),
            Action::StartDrag => {
                let target = take(b);
                let lock = truth(take(b));
                let bounded = count_of(take(b)) > 0;
                let mut args = vec![target, lock];
                if bounded {
                    let mut area: Vec<Expr> = (0..4).map(|_| take(b)).collect();
                    area.reverse();
                    args.extend(area);
                }

                simple_call("startDrag", args)
            }
            Action::GetUrl(u) => {
                let (url, target) = (self.str(u.url), self.str(u.target));
                match url.strip_prefix("FSCommand:") {
                    Some(cmd) => simple_call("fscommand", vec![Expr::Str(cmd.to_string()), Expr::Str(target)]),
                    None => simple_call("getURL", vec![Expr::Str(url), Expr::Str(target)]),
                }
            }
            Action::GetUrl2(u) => {
                let target = take(b);
                let url = take(b);
                let level = level_of(&target).filter(|_| u.is_load_vars() && !u.is_target_sprite());
                let word = match (u.is_load_vars(), u.is_target_sprite()) {
                    (true, _) if level.is_some() => "loadVariablesNum",
                    (true, _) => "loadVariables",
                    (_, true) => "loadMovie",
                    _ => "getURL",
                };
                let target = level.unwrap_or(target);
                let mut args = vec![url, target];
                match u.send_vars_method() {
                    SendVarsMethod::None => {}
                    SendVarsMethod::Get => args.push(Expr::Str("GET".into())),
                    SendVarsMethod::Post => args.push(Expr::Str("POST".into())),
                }

                simple_call(word, args)
            }
            Action::Unknown(u) => {
                b.stmts.push(Stmt::Comment(format!("unknown action 0x{:02x}", u.opcode)));
                return;
            }
            _ => return,
        };
        b.stmts.push(Stmt::Expr(e));
    }
}

fn truth(e: Expr) -> Expr {
    match e {
        Expr::Int(n) => lit((n != 0).to_string()),
        other => other,
    }
}

fn double(v: f64, text: String) -> Expr {
    match v.fract() == 0.0 && v.abs() < 1e15 && !(v == 0.0 && v.is_sign_negative()) {
        true => Expr::Int(v as i64),
        false => lit(text),
    }
}

fn level_of(target: &Expr) -> Option<Expr> {
    match target {
        Expr::Str(s) => s.strip_prefix("_level")?.parse::<u32>().ok().filter(|n| *s == format!("_level{n}")).map(|n| Expr::Int(n as i64)),
        Expr::Binary("add", l, r) if **l == Expr::Str("_level".into()) => Some((**r).clone()),
        _ => None,
    }
}

fn prop_name(e: Expr) -> Expr {
    match e {
        Expr::Int(n) if (0..22).contains(&n) => name(PROPS[n as usize]),
        Expr::Str(s) => s.parse::<usize>().ok().and_then(|n| PROPS.get(n)).map(|p| name(*p)).unwrap_or(Expr::Str(s)),
        other => other,
    }
}

fn preloads(flags: FunctionFlags) -> HashMap<u8, String> {
    let order = [
        (FunctionFlags::PRELOAD_THIS, "this"),
        (FunctionFlags::PRELOAD_ARGUMENTS, "arguments"),
        (FunctionFlags::PRELOAD_SUPER, "super"),
        (FunctionFlags::PRELOAD_ROOT, "_root"),
        (FunctionFlags::PRELOAD_PARENT, "_parent"),
        (FunctionFlags::PRELOAD_GLOBAL, "_global"),
    ];

    order.iter().filter(|(f, _)| flags.contains(*f)).enumerate().map(|(i, (_, n))| (i as u8 + 1, n.to_string())).collect()
}

pub fn branch(mut test: Expr, mut yes: usize, mut no: usize) -> Term {
    while let Expr::Unary("!", inner) = test {
        test = *inner;
        std::mem::swap(&mut yes, &mut no);
    }

    Term::Cond(test, yes, no)
}

fn null_test(e: &Expr) -> Option<&Expr> {
    match e {
        Expr::Binary("==", l, r) if **r == lit("null") => Some(l),
        _ => None,
    }
}

fn from_stack(e: &Expr) -> bool {
    match e {
        Expr::Entry(0) => true,
        Expr::Assign("=", _, v) | Expr::Dup(_, v) => from_stack(v),
        _ => false,
    }
}

fn unwind_loops(g: &mut Graph) {
    for i in 0..g.blocks.len() {
        let out = match &g.blocks[i].term {
            Term::Cond(e, yes, no) if *no == i && g.blocks[i].stmts.is_empty() && null_test(e).is_some_and(from_stack) => *yes,
            _ => continue,
        };
        g.blocks[i] = Block { term: Term::Goto(out), ..Default::default() };
    }
}

fn find_for_in(g: &mut Graph) {
    for p in 0..g.blocks.len() {
        let head = match (&g.blocks[p].term, g.blocks[p].out.last()) {
            (Term::Goto(h), Some(Expr::Keys(_))) => *h,
            _ => continue,
        };
        let (key, yes, no) = match &g.blocks[head].term {
            Term::Cond(e, yes, no) if null_test(e).is_some_and(from_stack) => (null_test(e).cloned(), *yes, *no),
            _ => continue,
        };
        let obj = match g.blocks[p].out.pop() {
            Some(Expr::Keys(o)) => o,
            _ => continue,
        };
        let block = &mut g.blocks[head];
        block.used = 0;
        let target = match key {
            Some(Expr::Assign(_, to, _)) => *to,
            _ => {
                block.out.clear();

                name("_key_")
            }
        };
        block.term = Term::ForIn(Expr::Assign("=", Box::new(target), obj), no, yes);
    }
}

fn case_test(e: &Expr) -> Option<Vec<(&Expr, &Expr)>> {
    match e {
        Expr::Binary("===", l, r) => Some(vec![(&**l, &**r)]),
        Expr::Binary("||", l, r) => Some([case_test(l)?, case_test(r)?].concat()),
        _ => None,
    }
}

fn find_switches(g: &mut Graph) {
    for b in 0..g.blocks.len() {
        let (subject, reg, first, hit, mut next) = match &g.blocks[b].term {
            Term::Cond(e, yes, no) => match case_test(e).as_deref() {
                Some([(Expr::Assign("=", r, v), test), rest @ ..]) if rest.iter().all(|(l, _)| *l == &**r) => {
                    let tests = std::iter::once(*test).chain(rest.iter().map(|(_, t)| *t)).map(|t| Some(t.clone())).collect::<Vec<_>>();

                    ((**v).clone(), (**r).clone(), tests, *yes, *no)
                }
                _ => continue,
            },
            _ => continue,
        };
        let mut cases = vec![(first, hit)];
        let mut eaten = Vec::new();
        loop {
            let block = &g.blocks[next];
            let test = match &block.term {
                Term::Cond(e, yes, no) if block.stmts.is_empty() && block.out.is_empty() => case_test(e).filter(|l| l.iter().all(|(l, _)| **l == reg)).map(|l| (l.into_iter().map(|(_, t)| Some(t.clone())).collect::<Vec<_>>(), *yes, *no)),
                _ => None,
            };
            match test.filter(|_| !eaten.contains(&next)) {
                Some((t, yes, no)) => {
                    eaten.push(next);
                    cases.push((t, yes));
                    next = no;
                }
                None => break,
            }
        }

        cases.push((vec![None], next));
        g.blocks[b].term = Term::Switch(subject, cases);
    }
}

fn finish(body: &mut Vec<Stmt>, params: &[String]) {
    clean(body);
    super::ast::walk_exprs(body, &mut plain_key);
    plain_sets(body);
    tidy::tidy(body);
    tidy::declare_locals(body, &|n| n.starts_with("_loc") && n.ends_with('_') && !params.iter().any(|p| p == n), &|_| None);
    tidy::renumber(body);
}

fn plain_key(e: &mut Expr) {
    if let Expr::Index(obj, key) = e
        && let Expr::Str(s) = &**key
        && is_ident(s)
    {
        *e = member((**obj).clone(), s.clone());
    }
}

fn plain_set(s: &mut Stmt) {
    let (local, args) = match (is_call(s, "@local"), is_call(s, "set")) {
        (Some(a), _) => (true, a.clone()),
        (_, Some(a)) => (false, a.clone()),
        _ => return,
    };
    let (key, value) = match args.as_slice() {
        [k, v] => (k.clone(), v.clone()),
        _ => return,
    };
    *s = match (local, key) {
        (true, Expr::Str(k)) if is_ident(&k) => Stmt::Var(k, None, Some(value)),
        (false, Expr::Str(k)) if is_ident(&k) => Stmt::Expr(assign(name(k), value)),
        (_, k) => Stmt::Expr(simple_call("set", vec![k, value])),
    };
}

fn plain_sets(body: &mut [Stmt]) {
    for s in body.iter_mut().filter(|s| !matches!(s, Stmt::Func(_))) {
        plain_set(s);
        s.bodies(&mut |b| plain_sets(b));
    }
}

fn is_call<'a>(s: &'a Stmt, f: &str) -> Option<&'a Vec<Expr>> {
    match s {
        Stmt::Expr(Expr::Call(t, args)) if **t == name(f) => Some(args),
        _ => None,
    }
}

fn clean(body: &mut Vec<Stmt>) {
    body.iter_mut().filter(|s| !matches!(s, Stmt::Func(_))).for_each(|s| s.bodies(&mut clean));
    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    for mut s in std::mem::take(body) {
        if matches!(&s, Stmt::Expr(Expr::Entry(_))) {
            continue;
        }

        if is_call(&s, "play").is_some()
            && let Some(Stmt::Expr(Expr::Call(f, args))) = out.last_mut()
            && **f == name("gotoAndStop")
            && matches!(args.as_slice(), [Expr::Int(_) | Expr::Str(_)])
        {
            **f = name("gotoAndPlay");
            continue;
        }

        if let Stmt::ForIn { key, declare, body, .. } = &mut s {
            lift_key(key, declare, body);
        }

        if let Stmt::Try(_, catches, _) = &mut s {
            catches.iter_mut().for_each(name_catch);
        }

        let closes = is_call(&s, "tellTarget").is_some_and(|a| matches!(a.as_slice(), [Expr::Str(t)] if t.is_empty()));
        let open = out.iter().rposition(|p| is_call(p, "tellTarget").is_some());
        if closes && let Some(i) = open {
            let inner = out.split_off(i + 1);
            if let Some(Stmt::Expr(e)) = out.pop() {
                out.push(Stmt::With(e, inner));
            }

            continue;
        }

        out.push(s);
    }

    *body = out;
}

fn name_catch(c: &mut Catch) {
    let thrown = name(c.name.clone());
    let typed = match c.body.first() {
        Some(Stmt::If(Expr::Binary("==", l, _), yes, _)) if matches!(yes.as_slice(), [Stmt::Throw(t)] if *t == thrown) => match undup((**l).clone()) {
            Expr::Cast(kind, e) if undup((*e).clone()) == thrown => Some(super::print::text(&kind)),
            _ => None,
        },
        _ => None,
    };
    let at = typed.is_some() as usize;
    if let Some(Stmt::Var(n, _, Some(v))) = c.body.get(at)
        && (typed.is_some() || *v == thrown)
    {
        c.name = n.clone();
        c.kind = typed;
        c.body.drain(..=at);
    }
}

fn lift_key(key: &mut Expr, declare: &mut bool, body: &mut Vec<Stmt>) {
    match body.first() {
        Some(Stmt::Var(n, _, Some(v))) if v == key => {
            *key = name(n.clone());
            *declare = true;
        }
        Some(Stmt::Expr(Expr::Assign("=", to, v))) if **v == *key => {
            let to = (**to).clone();
            *key = to;
        }
        _ => return,
    }

    body.remove(0);
}
