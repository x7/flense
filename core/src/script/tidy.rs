use super::ast::{Case, Expr, Label, Stmt, each_expr, lit, negate};

const FINALS: usize = 10_000_000;

pub fn tidy(body: &mut Vec<Stmt>) {
    finals(body);
    block(body);
    drop_returns(body);

    each_expr(body, &mut |e| e.walk(&mut compound));
    block(body);
    bumps(body);
}

fn set_to(s: &Stmt) -> Option<(&str, i64)> {
    match s {
        Stmt::Expr(Expr::Assign("=", to, v)) => match (&**to, &**v) {
            (Expr::Name(n), Expr::Int(k)) if n.starts_with("_tmp") => Some((n, *k)),
            _ => None,
        },
        _ => None,
    }
}

fn final_state(s: &Stmt) -> Option<(String, i64)> {
    match s {
        Stmt::Try(_, catches, None) => {
            let last = catches.last().filter(|c| c.kind.as_deref() == Some("*"))?;

            last.body.last().and_then(set_to).map(|(n, k)| (n.to_string(), k))
        }
        _ => None,
    }
}

fn land(body: &mut Vec<Stmt>, state: &str, cases: &[Case]) {
    let mut out = Vec::with_capacity(body.len());
    for mut s in std::mem::take(body) {
        s.bodies(&mut |b| land(b, state, cases));
        match set_to(&s) {
            Some((n, k)) if n == state => {
                let hit = cases.iter().find(|c| c.tests.contains(&Some(Expr::Int(k))));
                out.extend(hit.map(|c| c.body.clone()).unwrap_or_default());
            }
            _ => out.push(s),
        }
    }

    *body = out;
}

fn finals(body: &mut Vec<Stmt>) {
    body.iter_mut().for_each(|s| s.bodies(&mut finals));
    let mut i = 0;
    while i < body.len() {
        if let Some((state, _)) = final_state(&body[i]) {
            join_final(body, i, &state);
        }

        i += 1;
    }
}

fn join_final(body: &mut Vec<Stmt>, at: usize, state: &str) {
    let found = body.iter().skip(at).position(|s| matches!(s, Stmt::Switch(_, Expr::Name(n), _) if n == state));
    let end = match found {
        Some(n) => at + n,
        None => return,
    };
    let mut cases = match body.remove(end) {
        Stmt::Switch(_, _, cases) => cases,
        _ => return,
    };
    let n = FINALS + at + 1000 * cases.len();
    for c in &mut cases {
        let plain = !super::ast::ends(&c.body) && !c.tests.contains(&None);
        if plain {
            c.body.push(Stmt::Break(None));
        }

        leave_switch(&mut c.body, n);
    }

    let last: Vec<Stmt> = body.drain(at + 1..end).collect();
    let mut rest = cases.iter().find(|c| c.tests.contains(&None)).map(|c| c.body.clone()).unwrap_or_default();
    while is_break(rest.last(), n) {
        rest.pop();
    }

    if let Stmt::Try(inner, catches, fin) = &mut body[at] {
        catches.pop();
        land(inner, state, &cases);
        catches.iter_mut().for_each(|c| land(&mut c.body, state, &cases));
        *fin = Some(last);
        if catches.is_empty() && matches!(inner.as_slice(), [Stmt::Try(_, _, None)])
            && let Some(Stmt::Try(b, c, _)) = inner.pop()
        {
            *inner = b;
            *catches = c;
        }
    }

    let mut whole = vec![body.remove(at)];
    whole.append(&mut rest);
    match mentions(&mut whole, n) {
        true => body.insert(at, Stmt::Labeled(n, whole)),
        false => drop(body.splice(at..at, whole)),
    }
}

fn leave_switch(body: &mut [Stmt], n: usize) {
    for s in body {
        match s {
            Stmt::Break(None) => *s = Stmt::Break(Some(n)),
            Stmt::While(..) | Stmt::DoWhile(..) | Stmt::For(..) | Stmt::ForIn { .. } | Stmt::Switch(..) => {}
            _ => s.bodies(&mut |b| leave_switch(b, n)),
        }
    }
}

fn drop_returns(body: &mut Vec<Stmt>) {
    while matches!(body.last(), Some(Stmt::Return(None))) {
        body.pop();
    }

    if let Some(Stmt::If(test, yes, no)) = body.last_mut() {
        drop_returns(yes);
        drop_returns(no);
        if yes.is_empty() && !no.is_empty() {
            *test = negate(std::mem::replace(test, lit("")));
            std::mem::swap(yes, no);
        }
    }
}

fn bump(e: &mut Expr) {
    if let Expr::Unary(op @ ("++" | "--"), inner) = e {
        *e = Expr::Post(std::mem::replace(inner, Box::new(lit(""))), op);
    }
}

fn bumps(body: &mut Vec<Stmt>) {
    for s in body {
        match s {
            Stmt::Expr(e) => bump(e),
            Stmt::For(_, _, _, steps, _) => steps.iter_mut().for_each(bump),
            _ => {}
        }

        s.bodies(&mut bumps);
    }
}

fn block(body: &mut Vec<Stmt>) {
    for s in body.iter_mut() {
        s.bodies(&mut block);
    }

    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    for s in std::mem::take(body) {
        match s {
            Stmt::Labeled(n, inner) => unlabel(n, inner, &mut out),
            Stmt::While(label, test, inner) => {
                let next = shape_loop(label, test, inner);
                push_loop(next, &mut out);
            }
            other => out.push(other),
        }
    }

    *body = out;
}

fn unlabel(n: usize, mut inner: Vec<Stmt>, out: &mut Vec<Stmt>) {
    drop_tail(n, &mut inner);
    match mentions(&mut inner, n) {
        true => out.push(Stmt::Labeled(n, inner)),
        false => out.append(&mut inner),
    }
}

fn drop_tail(n: usize, body: &mut Vec<Stmt>) {
    let at = body.iter().position(|s| matches!(s, Stmt::If(_, yes, no) if no.is_empty() && is_break(yes.last(), n)));
    let split = at.filter(|i| i + 1 < body.len());
    if let Some(i) = split {
        let rest = body.split_off(i + 1);
        if let Some(Stmt::If(_, _, no)) = body.last_mut() {
            *no = rest;
        }
    }

    while is_break(body.last(), n) {
        body.pop();
    }

    match body.last_mut() {
        Some(Stmt::If(test, yes, no)) => {
            drop_tail(n, yes);
            drop_tail(n, no);
            if yes.is_empty() && !no.is_empty() {
                *test = negate(std::mem::replace(test, lit("")));
                std::mem::swap(yes, no);
            }
        }
        Some(Stmt::Try(inner, catches, _)) => {
            drop_tail(n, inner);
            catches.iter_mut().for_each(|c| drop_tail(n, &mut c.body));
        }
        Some(Stmt::Labeled(_, inner)) => drop_tail(n, inner),
        _ => {}
    }
}

fn is_break(s: Option<&Stmt>, n: usize) -> bool {
    matches!(s, Some(Stmt::Break(Some(l))) if *l == n)
}

fn mentions(body: &mut [Stmt], n: usize) -> bool {
    body.iter_mut().any(|s| {
        let mut hit = matches!(s, Stmt::Break(Some(l)) | Stmt::Continue(Some(l)) if *l == n);
        s.bodies(&mut |b| hit |= mentions(b, n));

        hit
    })
}

fn continues(body: &mut [Stmt], label: Label) -> bool {
    body.iter_mut().any(|s| match s {
        Stmt::Continue(None) => true,
        Stmt::Continue(l) => *l == label,
        Stmt::While(..) | Stmt::DoWhile(..) | Stmt::For(..) | Stmt::ForIn { .. } | Stmt::Func(_) => {
            let mut hit = false;
            s.bodies(&mut |b| hit |= label.is_some_and(|n| mentions(b, n)));

            hit
        }
        other => {
            let mut hit = false;
            other.bodies(&mut |b| hit |= continues(b, label));

            hit
        }
    })
}

fn strip_continue(body: &mut Vec<Stmt>) {
    while matches!(body.last(), Some(Stmt::Continue(None))) {
        body.pop();
    }

    if let Some(Stmt::If(_, yes, no)) = body.last_mut() {
        strip_continue(yes);
        strip_continue(no);
    }
}

fn breaks_out(s: Option<&Stmt>) -> bool {
    matches!(s, Some(Stmt::If(_, yes, no)) if no.is_empty() && matches!(yes.as_slice(), [Stmt::Break(None)]))
}

fn shape_loop(label: Label, test: Expr, mut body: Vec<Stmt>) -> Stmt {
    strip_continue(&mut body);
    if test != lit("true") {
        return Stmt::While(label, test, body);
    }

    if breaks_out(body.first())
        && let Stmt::If(c, ..) = body.remove(0)
    {
        return Stmt::While(label, negate(c), body);
    }

    let tail_test = breaks_out(body.last()) && !continues(&mut body, label);
    if tail_test && let Some(Stmt::If(c, ..)) = body.pop() {
        return Stmt::DoWhile(label, negate(c), body);
    }

    Stmt::While(label, test, body)
}

fn assigned(e: &Expr) -> Option<&str> {
    match e {
        Expr::Assign(_, to, _) | Expr::Post(to, _) | Expr::Unary("++" | "--", to) => match &**to {
            Expr::Name(n) => Some(n),
            _ => None,
        },
        _ => None,
    }
}

fn starts(s: Option<&Stmt>, var: &str) -> bool {
    match s {
        Some(Stmt::Var(n, _, Some(_))) => n == var,
        Some(Stmt::Expr(e @ Expr::Assign("=", ..))) => assigned(e) == Some(var),
        _ => false,
    }
}

fn push_loop(s: Stmt, out: &mut Vec<Stmt>) {
    let (label, test, mut body) = match s {
        Stmt::While(l, t, b) => (l, t, b),
        other => {
            out.push(other);
            return;
        }
    };
    let var = match body.last() {
        Some(Stmt::Expr(e)) => assigned(e).map(str::to_string),
        _ => None,
    };
    let fits = var.as_ref().is_some_and(|v| test.count_name(v) > 0 && starts(out.last(), v)) && !continues(&mut body, label);
    if !fits {
        out.push(Stmt::While(label, test, body));
        return;
    }

    let step = match body.pop() {
        Some(Stmt::Expr(e)) => e,
        _ => return,
    };
    if let [Stmt::Labeled(n, inner)] = body.as_mut_slice() {
        let n = *n;
        let mut inner = std::mem::take(inner);
        relabel(&mut inner, n, false);
        strip_continue(&mut inner);
        body = match mentions(&mut inner, n) {
            true => vec![Stmt::Labeled(n, inner)],
            false => inner,
        };
    }

    let init = out.pop().into_iter().collect();
    out.push(Stmt::For(label, init, test, vec![step], body));
}

fn relabel(body: &mut [Stmt], n: usize, nested: bool) {
    for s in body {
        if matches!(s, Stmt::Break(Some(l)) if *l == n) && !nested {
            *s = Stmt::Continue(None);
            continue;
        }

        let deeper = nested || matches!(s, Stmt::While(..) | Stmt::DoWhile(..) | Stmt::For(..) | Stmt::ForIn { .. });
        s.bodies(&mut |b| relabel(b, n, deeper));
    }
}

fn compound(e: &mut Expr) {
    if let Expr::Unary("!", inner) = e
        && matches!(**inner, Expr::Binary("==" | "!=" | "===" | "!==", ..))
    {
        *e = negate(std::mem::replace(inner, lit("")));
        return;
    }

    let (to, value) = match e {
        Expr::Assign("=", to, value) if to.is_pure() => (to, value),
        _ => return,
    };
    if let Expr::Call(f, list) = &mut **value
        && matches!(&**f, Expr::Name(n) if matches!(n.as_str(), "int" | "uint" | "Number"))
        && matches!(list.as_slice(), [Expr::Binary("+" | "-", l, r)] if l == to && **r == Expr::Int(1))
    {
        **value = list.remove(0);
    }

    let (op, right) = match &mut **value {
        Expr::Binary(op, l, r) if l == to => (*op, r),
        _ => return,
    };
    let full = match op {
        "+" => "+=",
        "-" => "-=",
        "*" => "*=",
        "/" => "/=",
        "%" => "%=",
        "&" => "&=",
        "|" => "|=",
        "^" => "^=",
        "<<" => "<<=",
        ">>" => ">>=",
        ">>>" => ">>>=",
        _ => return,
    };
    let target = std::mem::replace(to, Box::new(lit("")));
    let one = **right == Expr::Int(1);
    *e = match full {
        "+=" if one => Expr::Unary("++", target),
        "-=" if one => Expr::Unary("--", target),
        _ => Expr::Assign(full, target, std::mem::replace(right, Box::new(lit("")))),
    };
}

fn held(a: &Stmt, b: Option<&Stmt>) -> Option<(String, Stmt, usize)> {
    if let (Stmt::Expr(Expr::Assign("=", t, v)), Some(Stmt::Expr(Expr::Assign("=", to, r)))) = (a, b)
        && let (Expr::Name(n), Expr::Name(_), Expr::Member(_, test)) = (&**t, &**to, &**v)
    {
        let next = Stmt::Expr(Expr::Assign("=", to.clone(), v.clone()));

        return (r == t && to != t && test.starts_with('(')).then(|| (n.clone(), next, 2));
    }

    let (n, v, uses) = held_return(a, b)?;

    Some((n, Stmt::Return(Some(v)), uses))
}

fn held_return(a: &Stmt, b: Option<&Stmt>) -> Option<(String, Expr, usize)> {
    match (a, b) {
        (Stmt::Expr(Expr::Assign("=", to, v)), Some(Stmt::Return(Some(r)))) if to == &Box::new(r.clone()) => match r {
            Expr::Name(n) => Some((n.clone(), (**v).clone(), 2)),
            _ => None,
        },
        (Stmt::Return(Some(Expr::Assign("=", to, v))), _) => match &**to {
            Expr::Name(n) => Some((n.clone(), (**v).clone(), 1)),
            _ => None,
        },
        _ => None,
    }
}

fn count_held(body: &mut [Stmt], out: &mut std::collections::HashMap<String, usize>) {
    for i in 0..body.len() {
        if let Some((n, _, uses)) = held(&body[i], body.get(i + 1)) {
            *out.entry(n).or_default() += uses;
        }

        body[i].bodies(&mut |b| count_held(b, out));
    }
}

fn fold_held(body: &mut Vec<Stmt>, only: &[String]) {
    let mut i = 0;
    while i < body.len() {
        body[i].bodies(&mut |b| fold_held(b, only));
        let hit = held(&body[i], body.get(i + 1)).filter(|h| only.contains(&h.0));
        if let Some((_, v, uses)) = hit {
            body.splice(i..i + uses, [v]);
        }

        i += 1;
    }
}

pub fn plain_returns(body: &mut Vec<Stmt>, wanted: &dyn Fn(&str) -> bool) {
    let mut held = std::collections::HashMap::new();
    count_held(body, &mut held);
    held.retain(|n, uses| {
        let mut all = 0;
        super::ast::walk_exprs(body, &mut |e| all += matches!(e, Expr::Name(x) if x == n) as usize);

        wanted(n) && all == *uses
    });
    let only: Vec<String> = held.into_keys().collect();
    if !only.is_empty() {
        fold_held(body, &only);
    }
}

pub fn renumber(body: &mut [Stmt]) {
    let mut seen = Vec::new();
    number(body, &mut seen);
}

fn number(body: &mut [Stmt], seen: &mut Vec<usize>) {
    let fix = |n: &mut usize, seen: &mut Vec<usize>| {
        let at = seen.iter().position(|s| s == n).unwrap_or_else(|| {
            seen.push(*n);

            seen.len() - 1
        });
        *n = at + 1;
    };
    for s in body {
        match s {
            Stmt::Labeled(n, _) => fix(n, seen),
            Stmt::While(Some(n), ..) | Stmt::DoWhile(Some(n), ..) | Stmt::For(Some(n), ..) | Stmt::ForIn { label: Some(n), .. } | Stmt::Switch(Some(n), ..) | Stmt::Break(Some(n)) | Stmt::Continue(Some(n)) => fix(n, seen),
            _ => {}
        }

        s.bodies(&mut |b| number(b, seen));
    }
}


fn names_of(e: &mut Expr, wanted: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
    match e {
        Expr::Func(_) => return,
        Expr::Name(n) if wanted(n) && !out.contains(n) => out.push(n.clone()),
        _ => {}
    }

    e.each(&mut |x| names_of(x, wanted, out));
}

fn names_under(s: &mut Stmt, wanted: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
    if matches!(s, Stmt::Func(_)) {
        return;
    }

    s.own_exprs(&mut |e| names_of(e, wanted, out));
    s.bodies(&mut |b| b.iter_mut().for_each(|x| names_under(x, wanted, out)));
}

fn names_in(s: &Stmt, wanted: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
    names_under(&mut s.clone(), wanted, out);
}

pub fn declare_locals(body: &mut Vec<Stmt>, wanted: &dyn Fn(&str) -> bool, kind: &dyn Fn(&str) -> Option<String>) {
    let mut seen: Vec<Vec<String>> = Vec::with_capacity(body.len());
    let mut all = Vec::new();
    for s in body.iter() {
        let mut names = Vec::new();
        names_in(s, wanted, &mut names);
        all.extend(names.iter().filter(|n| !all.contains(*n)).cloned().collect::<Vec<_>>());
        seen.push(names);
    }

    let mut hoisted = Vec::new();
    for n in all {
        let first = seen.iter().position(|l| l.contains(&n)).unwrap_or(0);
        let alone = seen.iter().filter(|l| l.contains(&n)).count() == 1;
        if !place(&mut body[first], &n, alone, kind) {
            hoisted.push((first, n));
        }
    }

    hoisted.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (at, n) in hoisted {
        let k = kind(&n);
        body.insert(at, Stmt::Var(n, k, None));
    }
}

fn place(s: &mut Stmt, n: &str, alone: bool, kind: &dyn Fn(&str) -> Option<String>) -> bool {
    match s {
        Stmt::Var(v, ..) if v == n => return true,
        Stmt::ForIn { key, declare, kind: k, .. } if alone && *key == super::ast::name(n) => {
            *declare = true;
            *k = kind(n);
            return true;
        }
        Stmt::Expr(Expr::Assign("=", to, value)) if **to == super::ast::name(n) && value.count_name(n) == 0 => {
            let value = std::mem::replace(&mut **value, lit(""));
            *s = Stmt::Var(n.to_string(), kind(n), Some(value));
            return true;
        }
        _ => {}
    }

    if !alone || matches!(s, Stmt::Func(_)) {
        return false;
    }

    if let Stmt::For(_, init, ..) = s {
        return init.first_mut().is_some_and(|i| place(i, n, false, kind));
    }

    let mut own = 0;
    s.own_exprs(&mut |e| own += e.count_name(n));
    let mut holders = 0;
    s.bodies(&mut |b| holders += b.iter().any(|x| holds(x, n)) as usize);
    if own > 0 || holders != 1 || matches!(s, Stmt::While(..) | Stmt::DoWhile(..)) && !is_local_to_loop(s, n) {
        return false;
    }

    s.bodies(&mut |b| {
        if b.iter().any(|x| holds(x, n)) {
            declare_locals(b, &|x| x == n, kind);
        }
    });

    true
}

fn holds(s: &Stmt, n: &str) -> bool {
    let mut list = Vec::new();
    names_in(s, &|x| x == n, &mut list);

    !list.is_empty()
}

fn is_local_to_loop(s: &mut Stmt, n: &str) -> bool {
    let mut ok = false;
    s.bodies(&mut |b| ok |= b.iter().find(|x| holds(x, n)).is_some_and(|x| matches!(x, Stmt::Expr(Expr::Assign("=", to, v)) if **to == super::ast::name(n) && v.count_name(n) == 0)));

    ok
}
