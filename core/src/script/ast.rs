#[derive(Clone, Debug, PartialEq, Default)]
pub struct Function {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<String>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Param {
    pub name: String,
    pub kind: Option<String>,
    pub default: Option<Expr>,
    pub rest: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Lit(String),
    Int(i64),
    Str(String),
    Name(String),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    New(Box<Expr>, Vec<Expr>),
    Unary(&'static str, Box<Expr>),
    Post(Box<Expr>, &'static str),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Assign(&'static str, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Array(Vec<Expr>),
    Object(Vec<(Expr, Expr)>),
    Func(Box<Function>),
    Generic(Box<Expr>, Vec<Expr>),
    Cast(Box<Expr>, Box<Expr>),
    Entry(usize),
    Dup(u32, Box<Expr>),
    Keys(Box<Expr>),
    HasNext(u32, u32),
    Next(bool, Box<Expr>, Box<Expr>),
    Scope(Box<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub tests: Vec<Option<Expr>>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Catch {
    pub name: String,
    pub kind: Option<String>,
    pub body: Vec<Stmt>,
}

pub type Label = Option<usize>;

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Expr(Expr),
    Var(String, Option<String>, Option<Expr>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Label, Expr, Vec<Stmt>),
    DoWhile(Label, Expr, Vec<Stmt>),
    For(Label, Vec<Stmt>, Expr, Vec<Expr>, Vec<Stmt>),
    ForIn { label: Label, each: bool, declare: bool, key: Expr, kind: Option<String>, obj: Expr, body: Vec<Stmt> },
    Switch(Label, Expr, Vec<Case>),
    Try(Vec<Stmt>, Vec<Catch>, Option<Vec<Stmt>>),
    With(Expr, Vec<Stmt>),
    Return(Option<Expr>),
    Throw(Expr),
    Break(Label),
    Continue(Label),
    Labeled(usize, Vec<Stmt>),
    Func(Function),
    Comment(String),
}

pub fn name(s: impl Into<String>) -> Expr {
    Expr::Name(s.into())
}

pub fn lit(s: impl Into<String>) -> Expr {
    Expr::Lit(s.into())
}

pub fn member(obj: Expr, field: impl Into<String>) -> Expr {
    Expr::Member(Box::new(obj), field.into())
}

pub fn call(target: Expr, args: Vec<Expr>) -> Expr {
    Expr::Call(Box::new(target), args)
}

pub fn binary(op: &'static str, a: Expr, b: Expr) -> Expr {
    Expr::Binary(op, Box::new(a), Box::new(b))
}

pub fn unary(op: &'static str, a: Expr) -> Expr {
    Expr::Unary(op, Box::new(a))
}

pub fn assign(to: Expr, value: Expr) -> Expr {
    Expr::Assign("=", Box::new(to), Box::new(value))
}

pub fn negate(e: Expr) -> Expr {
    match e {
        Expr::Unary("!", inner) => *inner,
        Expr::Binary("==", a, b) => Expr::Binary("!=", a, b),
        Expr::Binary("!=", a, b) => Expr::Binary("==", a, b),
        Expr::Binary("===", a, b) => Expr::Binary("!==", a, b),
        Expr::Binary("!==", a, b) => Expr::Binary("===", a, b),
        Expr::Lit(s) if s == "true" => lit("false"),
        Expr::Lit(s) if s == "false" => lit("true"),
        other => unary("!", other),
    }
}

pub fn undup(e: Expr) -> Expr {
    match e {
        Expr::Dup(_, inner) => undup(*inner),
        other => other,
    }
}

impl Expr {
    pub fn each(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        match self {
            Expr::Lit(_) | Expr::Int(_) | Expr::Str(_) | Expr::Name(_) | Expr::Entry(_) | Expr::HasNext(..) => {}
            Expr::Member(a, _) | Expr::Unary(_, a) | Expr::Post(a, _) | Expr::Dup(_, a) | Expr::Keys(a) | Expr::Scope(a) => f(a),
            Expr::Index(a, b) | Expr::Binary(_, a, b) | Expr::Assign(_, a, b) | Expr::Next(_, a, b) | Expr::Cast(a, b) => {
                f(a);
                f(b);
            }
            Expr::Cond(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }
            Expr::Call(a, args) | Expr::New(a, args) | Expr::Generic(a, args) => {
                f(a);
                args.iter_mut().for_each(f);
            }
            Expr::Array(list) => list.iter_mut().for_each(f),
            Expr::Object(list) => {
                for (k, v) in list {
                    f(k);
                    f(v);
                }
            }
            Expr::Func(func) => each_expr(&mut func.body, f),
        }
    }

    pub fn walk(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        self.each(&mut |e| e.walk(f));
        f(self);
    }

    pub fn is_pure(&self) -> bool {
        match self {
            Expr::Call(..) | Expr::New(..) | Expr::Assign(..) | Expr::Post(..) | Expr::Unary("++" | "--" | "delete", _) => false,
            Expr::Lit(_) | Expr::Int(_) | Expr::Str(_) | Expr::Name(_) | Expr::Entry(_) | Expr::HasNext(..) | Expr::Func(_) => true,
            Expr::Member(a, _) | Expr::Unary(_, a) | Expr::Dup(_, a) | Expr::Keys(a) | Expr::Scope(a) => a.is_pure(),
            Expr::Index(a, b) | Expr::Binary(_, a, b) | Expr::Next(_, a, b) | Expr::Cast(a, b) => a.is_pure() && b.is_pure(),
            Expr::Cond(a, b, c) => a.is_pure() && b.is_pure() && c.is_pure(),
            Expr::Array(list) => list.iter().all(Expr::is_pure),
            Expr::Object(list) => list.iter().all(|(k, v)| k.is_pure() && v.is_pure()),
            Expr::Generic(a, _) => a.is_pure(),
        }
    }

    pub fn silent_pop(&self) -> bool {
        let mut reads = false;
        self.clone().walk(&mut |e| reads |= matches!(e, Expr::Member(..) | Expr::Index(..)));

        matches!(self, Expr::Dup(..)) || (self.is_pure() && !reads && !matches!(self, Expr::Entry(_)))
    }

    pub fn count_name(&self, want: &str) -> usize {
        let mut n = 0;
        self.clone().walk(&mut |e| n += matches!(e, Expr::Name(s) if s == want) as usize);

        n
    }
}

impl Stmt {
    pub fn bodies(&mut self, f: &mut dyn FnMut(&mut Vec<Stmt>)) {
        match self {
            Stmt::If(_, a, b) => {
                f(a);
                f(b);
            }
            Stmt::While(_, _, b) | Stmt::DoWhile(_, _, b) | Stmt::ForIn { body: b, .. } | Stmt::With(_, b) | Stmt::Labeled(_, b) => f(b),
            Stmt::For(_, init, _, _, b) => {
                f(init);
                f(b);
            }
            Stmt::Switch(_, _, cases) => cases.iter_mut().for_each(|c| f(&mut c.body)),
            Stmt::Try(b, catches, last) => {
                f(b);
                catches.iter_mut().for_each(|c| f(&mut c.body));
                last.iter_mut().for_each(f);
            }
            Stmt::Func(func) => f(&mut func.body),
            _ => {}
        }
    }

    pub fn own_exprs(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        match self {
            Stmt::Expr(e) | Stmt::Throw(e) | Stmt::If(e, ..) | Stmt::While(_, e, _) | Stmt::DoWhile(_, e, _) | Stmt::With(e, _) => f(e),
            Stmt::Var(_, _, Some(e)) | Stmt::Return(Some(e)) => f(e),
            Stmt::For(_, _, e, steps, _) => {
                f(e);
                steps.iter_mut().for_each(f);
            }
            Stmt::ForIn { key, obj, .. } => {
                f(key);
                f(obj);
            }
            Stmt::Switch(_, e, cases) => {
                f(e);
                cases.iter_mut().flat_map(|c| c.tests.iter_mut().flatten()).for_each(f);
            }
            _ => {}
        }
    }

    pub fn leaves(&self) -> bool {
        match self {
            Stmt::Return(_) | Stmt::Throw(_) | Stmt::Break(_) | Stmt::Continue(_) => true,
            Stmt::If(_, a, b) => ends(a) && ends(b),
            _ => false,
        }
    }
}

pub fn ends(body: &[Stmt]) -> bool {
    body.last().is_some_and(Stmt::leaves)
}

pub fn each_expr(body: &mut [Stmt], f: &mut dyn FnMut(&mut Expr)) {
    for s in body {
        s.own_exprs(f);
        s.bodies(&mut |b| each_expr(b, f));
    }
}

pub fn walk_exprs(body: &mut [Stmt], f: &mut dyn FnMut(&mut Expr)) {
    each_expr(body, &mut |e| e.walk(f));
}
