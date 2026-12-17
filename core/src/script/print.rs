use std::fmt::Write;

use super::ast::{Case, Expr, Function, Label, Param, Stmt};

pub struct Printer {
    pub out: String,
    depth: usize,
}

impl Default for Printer {
    fn default() -> Printer {
        Printer::new()
    }
}

pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 32 => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }

    out.push('"');

    out
}

pub fn number(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }

    if v.is_infinite() {
        return match v > 0.0 {
            true => "Infinity".into(),
            false => "-Infinity".into(),
        };
    }

    if v == 0.0 && v.is_sign_negative() {
        return "-0".into();
    }

    let size = v.abs();
    match size != 0.0 && !(1e-6..1e21).contains(&size) {
        true => format!("{v:e}"),
        false => format!("{v}"),
    }
}

pub fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let head = chars.next().is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | '$'));

    head && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
}

fn op_rank(op: &str) -> u8 {
    match op {
        "||" => 3,
        "&&" => 4,
        "|" => 5,
        "^" => 6,
        "&" => 7,
        "==" | "!=" | "===" | "!==" | "eq" | "ne" => 8,
        "<" | ">" | "<=" | ">=" | "instanceof" | "in" | "is" | "as" | "lt" | "gt" => 9,
        "<<" | ">>" | ">>>" => 10,
        "+" | "-" | "add" => 11,
        _ => 12,
    }
}

fn rank(e: &Expr) -> u8 {
    match e {
        Expr::Assign(..) => 1,
        Expr::Cond(..) => 2,
        Expr::Binary(op, ..) => op_rank(op),
        Expr::Unary(..) => 13,
        Expr::Int(n) if *n < 0 => 13,
        Expr::Lit(s) if s.starts_with('-') => 13,
        Expr::Post(..) => 14,
        Expr::Dup(_, inner) => rank(inner),
        Expr::Func(_) => 1,
        _ => 16,
    }
}

impl Printer {
    pub fn new() -> Printer {
        Printer { out: String::new(), depth: 0 }
    }

    pub fn line(&mut self, text: &str) {
        if !text.is_empty() {
            self.pad();
        }

        self.out.push_str(text);
        self.out.push('\n');
    }

    pub fn pad(&mut self) {
        for _ in 0..self.depth {
            self.out.push_str("    ");
        }
    }

    pub fn indent(&mut self, f: impl FnOnce(&mut Printer)) {
        self.depth += 1;
        f(self);
        self.depth -= 1;
    }

    fn at(&mut self, e: &Expr, min: u8) {
        let wrap = rank(e) < min;
        if wrap {
            self.out.push('(');
        }

        self.expr(e);
        if wrap {
            self.out.push(')');
        }
    }

    fn list(&mut self, items: &[Expr]) {
        for (i, e) in items.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }

            self.at(e, 1);
        }
    }

    pub fn params(&mut self, params: &[Param]) {
        self.out.push('(');
        for (i, p) in params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }

            if p.rest {
                self.out.push_str("...");
            }

            self.out.push_str(&p.name);
            if let Some(k) = p.kind.as_ref().filter(|_| !p.rest) {
                self.out.push(':');
                self.out.push_str(k);
            }

            if let Some(d) = &p.default {
                self.out.push_str(" = ");
                self.at(d, 1);
            }
        }

        self.out.push(')');
    }

    pub fn function(&mut self, f: &Function) {
        self.out.push_str("function");
        if !f.name.is_empty() {
            self.out.push(' ');
            self.out.push_str(&f.name);
        }

        self.params(&f.params);
        if let Some(r) = &f.ret {
            self.out.push(':');
            self.out.push_str(r);
        }

        self.block(&f.body);
    }

    pub fn block(&mut self, body: &[Stmt]) {
        self.out.push_str(" {\n");
        self.indent(|p| p.body(body));
        self.pad();
        self.out.push('}');
    }

    fn object(&mut self, items: &[(Expr, Expr)]) {
        self.out.push('{');
        for (i, (k, v)) in items.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }

            match k {
                Expr::Str(s) if is_ident(s) => self.out.push_str(s),
                other => self.at(other, 2),
            }

            self.out.push_str(": ");
            self.at(v, 1);
        }

        self.out.push('}');
    }

    fn unary(&mut self, op: &str, a: &Expr) {
        self.out.push_str(op);
        let word = op.ends_with(|c: char| c.is_alphabetic());
        let clash = matches!(a, Expr::Unary(inner, _) if inner.starts_with(op.chars().next().unwrap_or(' ')) && op != "!") || (op == "-" && matches!(a, Expr::Int(n) if *n < 0));
        if word || clash {
            self.out.push(' ');
        }

        self.at(a, 13);
    }

    pub fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Lit(s) | Expr::Name(s) => self.out.push_str(s),
            Expr::Int(n) => {
                let _ = write!(self.out, "{n}");
            }
            Expr::Str(s) => self.out.push_str(&quote(s)),
            Expr::Member(a, field) => {
                let min = match **a {
                    Expr::Int(_) => 17,
                    _ => 14,
                };
                self.at(a, min);
                self.out.push('.');
                self.out.push_str(field);
            }
            Expr::Index(a, b) => {
                self.at(a, 14);
                self.out.push('[');
                self.expr(b);
                self.out.push(']');
            }
            Expr::Call(a, args) => {
                self.at(a, 14);
                self.out.push('(');
                self.list(args);
                self.out.push(')');
            }
            Expr::Cast(kind, e) => {
                self.at(kind, 14);
                self.out.push('(');
                self.at(e, 1);
                self.out.push(')');
            }
            Expr::New(a, args) => {
                self.out.push_str("new ");
                let min = match **a {
                    Expr::Call(..) => 17,
                    _ => 14,
                };
                self.at(a, min);
                self.out.push('(');
                self.list(args);
                self.out.push(')');
            }
            Expr::Unary(op, a) => self.unary(op, a),
            Expr::Post(a, op) => {
                self.at(a, 14);
                self.out.push_str(op);
            }
            Expr::Binary(op, a, b) => {
                let r = op_rank(op);
                self.at(a, r);
                let _ = write!(self.out, " {op} ");
                self.at(b, r + 1);
            }
            Expr::Assign(op, a, b) => {
                self.at(a, 2);
                let _ = write!(self.out, " {op} ");
                self.at(b, 1);
            }
            Expr::Cond(a, b, c) => {
                self.at(a, 3);
                self.out.push_str(" ? ");
                self.at(b, 2);
                self.out.push_str(" : ");
                self.at(c, 2);
            }
            Expr::Array(items) => {
                self.out.push('[');
                self.list(items);
                self.out.push(']');
            }
            Expr::Object(items) => self.object(items),
            Expr::Func(f) => self.function(f),
            Expr::Generic(a, kinds) => {
                self.at(a, 14);
                self.out.push_str(".<");
                self.list(kinds);
                self.out.push('>');
            }
            Expr::Dup(_, a) | Expr::Scope(a) => self.expr(a),
            Expr::Keys(a) => {
                self.out.push_str("/* keys of */ ");
                self.at(a, 13);
            }
            Expr::Entry(n) => {
                let _ = write!(self.out, "_stack{n}_");
            }
            Expr::HasNext(a, b) => {
                let _ = write!(self.out, "hasnext(_loc{a}_, _loc{b}_)");
            }
            Expr::Next(value, a, b) => {
                let op = match value {
                    true => "nextvalue(",
                    false => "nextname(",
                };
                self.out.push_str(op);
                self.expr(a);
                self.out.push_str(", ");
                self.expr(b);
                self.out.push(')');
            }
        }
    }

    pub fn body(&mut self, body: &[Stmt]) {
        for s in body {
            self.stmt(s);
        }
    }

    fn head(&mut self, label: &Label) {
        self.pad();
        if let Some(n) = label {
            let _ = write!(self.out, "loop{n}: ");
        }
    }

    fn jump(&mut self, word: &str, label: &Label) {
        self.pad();
        self.out.push_str(word);
        if let Some(n) = label {
            let _ = write!(self.out, " loop{n}");
        }

        self.out.push_str(";\n");
    }

    fn close(&mut self, body: &[Stmt]) {
        self.block(body);
        self.out.push('\n');
    }

    fn simple(&mut self, s: &Stmt) {
        match s {
            Stmt::Expr(e) => {
                let guard = matches!(e, Expr::Func(_) | Expr::Object(_));
                let min = match guard {
                    true => 17,
                    false => 0,
                };
                self.at(e, min);
            }
            Stmt::Var(n, kind, value) => {
                let _ = write!(self.out, "var {n}");
                if let Some(k) = kind {
                    let _ = write!(self.out, ":{k}");
                }

                if let Some(v) = value {
                    self.out.push_str(" = ");
                    self.at(v, 1);
                }
            }
            _ => {}
        }
    }

    fn if_chain(&mut self, cond: &Expr, yes: &[Stmt], no: &[Stmt]) {
        self.out.push_str("if(");
        self.expr(cond);
        self.out.push(')');
        self.block(yes);
        match no {
            [] => {}
            [Stmt::If(c, y, n)] => {
                self.out.push_str(" else ");
                self.if_chain(c, y, n);
            }
            other => {
                self.out.push_str(" else");
                self.block(other);
            }
        }
    }

    fn switch(&mut self, subject: &Expr, cases: &[Case]) {
        self.out.push_str("switch(");
        self.expr(subject);
        self.out.push_str(") {\n");
        self.depth += 1;
        for case in cases {
            for test in &case.tests {
                self.pad();
                match test {
                    Some(t) => {
                        self.out.push_str("case ");
                        self.expr(t);
                        self.out.push_str(":\n");
                    }
                    None => self.out.push_str("default:\n"),
                }
            }

            self.indent(|p| p.body(&case.body));
        }

        self.depth -= 1;
        self.line("}");
    }

    pub fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Expr(_) | Stmt::Var(..) => {
                self.pad();
                self.simple(s);
                self.out.push_str(";\n");
            }
            Stmt::If(c, yes, no) => {
                self.pad();
                self.if_chain(c, yes, no);
                self.out.push('\n');
            }
            Stmt::While(label, c, body) => {
                self.head(label);
                self.out.push_str("while(");
                self.expr(c);
                self.out.push(')');
                self.close(body);
            }
            Stmt::DoWhile(label, c, body) => {
                self.head(label);
                self.out.push_str("do");
                self.block(body);
                self.out.push_str(" while(");
                self.expr(c);
                self.out.push_str(");\n");
            }
            Stmt::For(label, init, c, steps, body) => {
                self.head(label);
                self.out.push_str("for(");
                for (i, st) in init.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }

                    self.simple(st);
                }

                self.out.push_str("; ");
                self.expr(c);
                self.out.push_str("; ");
                self.list(steps);
                self.out.push(')');
                self.close(body);
            }
            Stmt::ForIn { label, each, declare, key, kind, obj, body } => {
                self.head(label);
                let word = match each {
                    true => "for each(",
                    false => "for(",
                };
                self.out.push_str(word);
                if *declare {
                    self.out.push_str("var ");
                }

                self.expr(key);
                if let Some(k) = kind {
                    let _ = write!(self.out, ":{k}");
                }

                self.out.push_str(" in ");
                self.expr(obj);
                self.out.push(')');
                self.close(body);
            }
            Stmt::Switch(label, subject, cases) => {
                self.head(label);
                self.switch(subject, cases);
            }
            Stmt::Try(body, catches, last) => {
                self.pad();
                self.out.push_str("try");
                self.block(body);
                for c in catches {
                    let kind = c.kind.as_ref().map(|k| format!(":{k}")).unwrap_or_default();
                    let _ = write!(self.out, " catch({}{kind})", c.name);
                    self.block(&c.body);
                }

                if let Some(f) = last {
                    self.out.push_str(" finally");
                    self.block(f);
                }

                self.out.push('\n');
            }
            Stmt::With(e, body) => {
                self.pad();
                let bare = matches!(e, Expr::Call(f, _) if matches!(&**f, Expr::Name(n) if n == "tellTarget"));
                if !bare {
                    self.out.push_str("with(");
                }

                self.expr(e);
                if !bare {
                    self.out.push(')');
                }

                self.close(body);
            }
            Stmt::Return(None) => self.line("return;"),
            Stmt::Return(Some(e)) | Stmt::Throw(e) => {
                self.pad();
                let word = match s {
                    Stmt::Throw(_) => "throw ",
                    _ => "return ",
                };
                self.out.push_str(word);
                self.expr(e);
                self.out.push_str(";\n");
            }
            Stmt::Break(l) => self.jump("break", l),
            Stmt::Continue(l) => self.jump("continue", l),
            Stmt::Labeled(n, body) => {
                self.pad();
                let _ = write!(self.out, "loop{n}:");
                self.close(body);
            }
            Stmt::Func(f) => {
                self.pad();
                self.function(f);
                self.out.push('\n');
            }
            Stmt::Comment(t) => self.line(&format!("// {t}")),
        }
    }
}

pub fn source(body: &[Stmt]) -> String {
    let mut p = Printer::new();
    p.body(body);

    p.out
}

pub fn text(e: &Expr) -> String {
    let mut p = Printer::new();
    p.expr(e);

    p.out
}
