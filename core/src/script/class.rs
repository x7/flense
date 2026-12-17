use super::ast::{Expr, Function, Stmt};
use super::print::Printer;

pub enum Member {
    Field { prefix: String, name: String, kind: Option<String>, value: Option<Expr> },
    Method { prefix: String, func: Function, bodiless: bool },
    Code(Vec<Stmt>),
    Setup(Vec<Stmt>),
}

pub struct ClassDef {
    pub header: String,
    pub members: Vec<Member>,
}

impl ClassDef {
    pub fn print(&self, p: &mut Printer) {
        lead(&self.header, p);
        p.out.push_str(" {\n");
        p.indent(|p| self.print_members(p));
        p.line("}");
    }

    pub fn print_members(&self, p: &mut Printer) {
        let mut fields_before = true;
        for (i, m) in self.members.iter().enumerate() {
            let field = matches!(m, Member::Field { .. });
            if i > 0 && !(field && fields_before) {
                p.line("");
            }

            fields_before = field;
            print_member(m, p);
        }
    }
}

fn lead(prefix: &str, p: &mut Printer) {
    let (meta, rest) = prefix.rsplit_once('\n').unwrap_or(("", prefix));
    meta.lines().for_each(|l| p.line(l));
    p.pad();
    p.out.push_str(rest);
}

fn print_member(m: &Member, p: &mut Printer) {
    match m {
        Member::Field { prefix, name, kind, value } => {
            lead(prefix, p);
            p.out.push_str(name);
            if let Some(k) = kind {
                p.out.push(':');
                p.out.push_str(k);
            }

            if let Some(v) = value {
                p.out.push_str(" = ");
                p.expr(v);
            }

            p.out.push_str(";\n");
        }
        Member::Method { prefix, func, bodiless: true } => {
            lead(prefix, p);
            p.out.push_str("function ");
            p.out.push_str(&func.name);
            p.params(&func.params);
            if let Some(r) = &func.ret {
                p.out.push(':');
                p.out.push_str(r);
            }

            p.out.push_str(";\n");
        }
        Member::Method { prefix, func, .. } => {
            lead(prefix, p);
            p.function(func);
            p.out.push('\n');
        }
        Member::Code(body) => p.body(body),
        Member::Setup(body) => {
            p.line("{");
            p.indent(|p| p.body(body));
            p.line("}");
        }
    }
}
