use anyhow::{Result, anyhow, bail};

use super::ast::{Case, Catch, Expr, Function, Param, Stmt, assign, binary, call, lit, member, name, unary};

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word(String),
    Num(String),
    Text(String),
    Op(&'static str),
    End,
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    line: usize,
    newline: bool,
}

const OPS: [&str; 58] = [
    ">>>=", "...", "===", "!==", ">>>", "<<=", ">>=", "&&=", "||=", "++", "--", "&&", "||", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "::", "..", ".<", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">",
    "=", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "?", ":", ".", "@", "#", "\\", "`",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassSrc {
    pub path: String,
    pub parent: Option<String>,
    pub interfaces: Vec<String>,
    pub is_interface: bool,
    pub members: Vec<MemberSrc>,
    pub setup: Vec<Stmt>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MemberSrc {
    Field { name: String, stat: bool, value: Option<Expr>, kind: Option<String>, head: Head },
    Method { func: Function, stat: bool, role: Role, head: Head },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head {
    pub access: String,
    pub is_override: bool,
    pub is_final: bool,
    pub constant: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Plain,
    Getter,
    Setter,
}

#[derive(Clone, Debug, Default)]
pub struct Source {
    pub package: String,
    pub imports: Vec<String>,
    pub body: Vec<Stmt>,
    pub classes: Vec<ClassSrc>,
    pub events: Vec<(String, Vec<Stmt>)>,
}

fn lex(src: &str) -> Result<Vec<Token>> {
    let c: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line, mut newline) = (0, 1, false);
    while i < c.len() {
        let two = (c[i], c.get(i + 1).copied().unwrap_or(' '));
        if c[i] == '\n' {
            line += 1;
            newline = true;
        }

        if c[i].is_whitespace() || c[i] == '\u{feff}' {
            i += 1;
            continue;
        }

        if two == ('/', '/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }

            continue;
        }

        if two == ('/', '*') {
            i += 2;
            while i + 1 < c.len() && (c[i], c[i + 1]) != ('*', '/') {
                line += (c[i] == '\n') as usize;
                i += 1;
            }

            i += 2;
            continue;
        }

        if matches!(c[i], '/' | '<') && starts_value(out.last())
            && let Some((parts, next)) = literal(&c, i).map_err(|e| anyhow!("line {line}: {e}"))?
        {
            let fresh = std::mem::take(&mut newline);
            out.extend(parts.into_iter().enumerate().map(|(k, tok)| Token { tok, line, newline: fresh && k == 0 }));
            line += c[i..next].iter().filter(|x| **x == '\n').count();
            i = next;
            continue;
        }

        let (tok, next) = token(&c, i).map_err(|e| anyhow!("line {line}: {e}"))?;
        out.push(Token { tok, line, newline: std::mem::take(&mut newline) });
        i = next;
    }

    out.push(Token { tok: Tok::End, line, newline: true });

    Ok(out)
}

fn starts_value(before: Option<&Token>) -> bool {
    match before.map(|t| &t.tok) {
        Some(Tok::Op(o)) => !matches!(*o, ")" | "]" | "}" | "++" | "--"),
        Some(Tok::Word(w)) => matches!(w.as_str(), "return" | "case" | "in" | "typeof" | "throw" | "else"),
        Some(_) => false,
        None => true,
    }
}

fn literal(c: &[char], i: usize) -> Result<Option<(Vec<Tok>, usize)>> {
    let (kind, args, end) = match c[i] {
        '/' => {
            let end = pattern_end(c, i).ok_or_else(|| anyhow!("unclosed regular expression"))?;
            let stop = (end + 1..c.len()).find(|k| !c[*k].is_alphabetic()).unwrap_or(c.len());

            ("RegExp", vec![c[i + 1..end].iter().collect::<String>(), c[end + 1..stop].iter().collect()], stop)
        }
        _ => {
            let tag = c.get(i + 1).is_some_and(|x| x.is_alphabetic() || matches!(x, '_' | '>' | '?' | '!'));
            if !tag {
                return Ok(None);
            }

            let end = markup_end(c, i).ok_or_else(|| anyhow!("unclosed XML"))?;
            let text: String = c[i..end].iter().collect();
            if text.contains('{') {
                bail!("XML with {{values}} in it isn't supported, build it as a string and pass it to new XML()");
            }

            (if_list(&text), vec![text], end)
        }
    };
    let mut out = vec![Tok::Word("new".into()), Tok::Word(kind.into()), Tok::Op("(")];
    for (k, a) in args.into_iter().enumerate() {
        if k > 0 {
            out.push(Tok::Op(","));
        }

        out.push(Tok::Text(a));
    }

    out.push(Tok::Op(")"));

    Ok(Some((out, end)))
}

fn if_list(text: &str) -> &'static str {
    match text.starts_with("<>") {
        true => "XMLList",
        false => "XML",
    }
}

fn pattern_end(c: &[char], i: usize) -> Option<usize> {
    let mut inside = false;
    let mut j = i + 1;
    while j < c.len() && c[j] != '\n' {
        match c[j] {
            '\\' => j += 1,
            '[' => inside = true,
            ']' => inside = false,
            '/' if !inside => return Some(j),
            _ => {}
        }

        j += 1;
    }

    None
}

fn markup_end(c: &[char], i: usize) -> Option<usize> {
    let mut depth = 0;
    let mut j = i;
    loop {
        j = (j..c.len()).find(|k| c[*k] == '<')?;
        let lead: String = c[j..(j + 9).min(c.len())].iter().collect();
        let closer = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")].into_iter().find(|p| lead.starts_with(p.0));
        if let Some((_, stop)) = closer {
            let stop: Vec<char> = stop.chars().collect();
            j += c[j..].windows(stop.len()).position(|w| w == stop)? + stop.len();
            continue;
        }

        let end = (j..c.len()).find(|k| c[*k] == '>')?;
        depth += match (c[j + 1], c[end - 1]) {
            ('/', _) => -1,
            (_, '/') => 0,
            _ => 1,
        };
        j = end + 1;
        if depth <= 0 {
            return Some(j);
        }
    }
}

fn token(c: &[char], i: usize) -> Result<(Tok, usize)> {
    let head = c[i];
    if head.is_alphabetic() || matches!(head, '_' | '$') {
        let end = (i..c.len()).find(|j| !(c[*j].is_alphanumeric() || matches!(c[*j], '_' | '$'))).unwrap_or(c.len());

        return Ok((Tok::Word(c[i..end].iter().collect()), end));
    }

    if head.is_ascii_digit() || head == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit) {
        return Ok(digits(c, i));
    }

    if matches!(head, '"' | '\'') {
        return text(c, i);
    }

    let op = OPS.iter().find(|o| o.chars().enumerate().all(|(k, ch)| c.get(i + k) == Some(&ch))).ok_or_else(|| anyhow!("unexpected character {head}"))?;

    Ok((Tok::Op(op), i + op.len()))
}

fn digits(c: &[char], i: usize) -> (Tok, usize) {
    let hex = c[i] == '0' && matches!(c.get(i + 1), Some('x' | 'X'));
    let mut j = i + 2 * hex as usize;
    while j < c.len() {
        let ok = match hex {
            true => c[j].is_ascii_hexdigit(),
            false => c[j].is_ascii_digit() || c[j] == '.' || matches!(c[j], 'e' | 'E') || (matches!(c[j], '-' | '+') && matches!(c[j - 1], 'e' | 'E')),
        };
        if !ok {
            break;
        }

        j += 1;
    }

    let named = c.get(j).is_some_and(|x| x.is_alphanumeric() || *x == '_');
    if named {
        let end = (j..c.len()).find(|k| !(c[*k].is_alphanumeric() || c[*k] == '_')).unwrap_or(c.len());

        return (Tok::Word(c[i..end].iter().collect()), end);
    }

    (Tok::Num(c[i..j].iter().collect()), j)
}

fn text(c: &[char], i: usize) -> Result<(Tok, usize)> {
    let mut out = String::new();
    let mut j = i + 1;
    while j < c.len() && c[j] != c[i] {
        if c[j] != '\\' {
            out.push(c[j]);
            j += 1;
            continue;
        }

        let e = *c.get(j + 1).ok_or_else(|| anyhow!("unclosed string"))?;
        let size = match e {
            'x' => 2,
            'u' => 4,
            _ => 0,
        };
        let hex: String = c.iter().skip(j + 2).take(size).collect();
        match e {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'x' | 'u' => out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}')),
            '\n' => {}
            other => out.push(other),
        }

        j += 2 + size;
    }

    match j < c.len() {
        true => Ok((Tok::Text(out), j + 1)),
        false => bail!("unclosed string"),
    }
}

pub struct Parser {
    toks: Vec<Token>,
    at: usize,
    labels: Vec<String>,
    no_in: bool,
}

fn level(op: &str) -> Option<u8> {
    let r = match op {
        "||" | "or" => 3,
        "&&" | "and" => 4,
        "|" => 5,
        "^" => 6,
        "&" => 7,
        "==" | "!=" | "===" | "!==" | "eq" | "ne" => 8,
        "<" | ">" | "<=" | ">=" | "instanceof" | "in" | "is" | "as" | "lt" | "gt" | "le" | "ge" => 9,
        "<<" | ">>" | ">>>" => 10,
        "+" | "-" | "add" => 11,
        "*" | "/" | "%" => 12,
        _ => return None,
    };

    Some(r)
}

const WORD_OPS: [&str; 13] = ["or", "and", "eq", "ne", "instanceof", "in", "is", "as", "lt", "gt", "le", "ge", "add"];
const ASSIGNS: [&str; 14] = ["=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ">>>=", "&&=", "||="];
const MODIFIERS: [&str; 12] = ["public", "private", "protected", "internal", "static", "final", "override", "dynamic", "intrinsic", "native", "virtual", "AS3"];

impl Parser {
    pub fn new(src: &str) -> Result<Parser> {
        Ok(Parser { toks: lex(src)?, at: 0, labels: Vec::new(), no_in: false })
    }

    fn peek(&self) -> &Tok {
        &self.toks[self.at].tok
    }

    fn ahead(&self, n: usize) -> &Tok {
        &self.toks[(self.at + n).min(self.toks.len() - 1)].tok
    }

    fn next(&mut self) -> Tok {
        let t = self.peek().clone();
        self.at = (self.at + 1).min(self.toks.len() - 1);

        t
    }

    fn fail<T>(&self, want: &str) -> Result<T> {
        let found = match self.peek() {
            Tok::Word(s) | Tok::Num(s) => s.clone(),
            Tok::Text(s) => super::print::quote(s),
            Tok::Op(s) => s.to_string(),
            Tok::End => "the end of the script".into(),
        };

        bail!("line {}: expected {want}, found {found}", self.toks[self.at].line)
    }

    fn is(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }

    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Word(s) if s == w)
    }

    fn eat(&mut self, op: &str) -> bool {
        let hit = self.is(op);
        self.at += hit as usize;

        hit
    }

    fn eat_word(&mut self, w: &str) -> bool {
        let hit = self.is_word(w);
        self.at += hit as usize;

        hit
    }

    fn need(&mut self, op: &str) -> Result<()> {
        match self.eat(op) {
            true => Ok(()),
            false => self.fail(op),
        }
    }

    fn word(&mut self) -> Result<String> {
        match self.next() {
            Tok::Word(s) => Ok(s),
            _ => {
                self.at -= 1;

                self.fail("a name")
            }
        }
    }

    fn path(&mut self) -> Result<String> {
        let mut out = match self.eat("*") {
            true => return Ok("*".into()),
            false => self.word()?,
        };
        loop {
            if self.eat(".") {
                out.push('.');
                out.push_str(&match self.eat("*") {
                    true => "*".to_string(),
                    false => self.word()?,
                });
                continue;
            }

            if self.eat(".<") {
                let inner = self.path()?;
                self.close_generic()?;
                out = format!("{out}.<{inner}>");
                continue;
            }

            return Ok(out);
        }
    }

    fn close_generic(&mut self) -> Result<()> {
        let rest = match self.peek() {
            Tok::Op(">>") => ">",
            Tok::Op(">>>") => ">>",
            Tok::Op(">=") => "=",
            _ => return self.need(">"),
        };
        self.toks[self.at].tok = Tok::Op(rest);

        Ok(())
    }

    fn end(&mut self) -> Result<()> {
        let soft = self.is("}") || *self.peek() == Tok::End || self.toks[self.at].newline;
        match self.eat(";") || soft {
            true => Ok(()),
            false => self.fail(";"),
        }
    }

    fn label(&mut self, n: &str) -> usize {
        let at = self.labels.iter().position(|l| l == n).unwrap_or_else(|| {
            self.labels.push(n.to_string());

            self.labels.len() - 1
        });

        at + 1
    }

    pub fn source(mut self) -> Result<Source> {
        let mut out = Source::default();
        let wrapped = self.eat_word("package");
        if wrapped {
            if !self.is("{") {
                out.package = self.path()?;
            }

            self.need("{")?;
        }

        while *self.peek() != Tok::End {
            if wrapped && self.eat("}") {
                continue;
            }

            self.item(&mut out)?;
        }

        Ok(out)
    }

    fn item(&mut self, out: &mut Source) -> Result<()> {
        if self.eat_word("import") {
            out.imports.push(self.path()?);

            return self.end();
        }

        if self.is("[") && self.meta() {
            return Ok(());
        }

        let event = matches!(self.peek(), Tok::Word(w) if matches!(w.as_str(), "on" | "onClipEvent")) && *self.ahead(1) == Tok::Op("(");
        if event {
            let head = self.event()?;
            out.events.push((head, self.braces()?));

            return Ok(());
        }

        let ahead = (0..5).find(|n| !matches!(self.ahead(*n), Tok::Word(w) if MODIFIERS.contains(&w.as_str()))).unwrap_or(0);
        if matches!(self.ahead(ahead), Tok::Word(w) if matches!(w.as_str(), "class" | "interface")) && matches!(self.ahead(ahead + 1), Tok::Word(_)) {
            self.at += ahead;
            let c = self.class()?;
            out.classes.push(c);

            return Ok(());
        }

        if ahead > 0 && matches!(self.ahead(ahead), Tok::Word(w) if matches!(w.as_str(), "function" | "var" | "const")) {
            self.at += ahead;
        }

        let s = self.stmt()?;
        out.body.extend(s);

        Ok(())
    }

    fn event(&mut self) -> Result<String> {
        let mut out = self.word()?;
        self.need("(")?;
        out.push('(');
        while !self.eat(")") {
            match self.next() {
                Tok::Word(w) => out.push_str(&w),
                Tok::Text(t) => out.push_str(&format!(" {}", super::print::quote(&t))),
                Tok::Op(",") => out.push_str(", "),
                _ => return self.fail("an event name"),
            }
        }

        out.push(')');

        Ok(out)
    }

    fn meta(&mut self) -> bool {
        let start = self.at;
        let mut depth = 0;
        loop {
            match self.next() {
                Tok::Op("[") => depth += 1,
                Tok::Op("]") => depth -= 1,
                Tok::End => {
                    self.at = start;

                    return false;
                }
                _ => {}
            }

            if depth == 0 {
                let fits = matches!(self.peek(), Tok::Word(_) | Tok::Op("["));
                if !fits {
                    self.at = start;
                }

                return fits;
            }
        }
    }

    fn class(&mut self) -> Result<ClassSrc> {
        let is_interface = self.word()? == "interface";
        let mut out = ClassSrc { path: self.path()?, is_interface, ..Default::default() };
        loop {
            if !is_interface && self.eat_word("extends") {
                out.parent = Some(self.path()?);
                continue;
            }

            if !self.eat_word("implements") && !self.eat(",") && !(is_interface && self.eat_word("extends")) {
                break;
            }

            out.interfaces.push(self.path()?);
        }

        self.need("{")?;
        while !self.eat("}") {
            self.class_item(&mut out)?;
        }

        Ok(out)
    }

    fn class_item(&mut self, out: &mut ClassSrc) -> Result<()> {
        if self.is("[") && self.meta() || self.eat(";") {
            return Ok(());
        }

        if self.is("{") {
            out.setup.extend(self.braces()?);

            return Ok(());
        }

        let mut stat = false;
        let mut head = Head::default();
        loop {
            let hit = match (self.peek(), self.ahead(1)) {
                (Tok::Word(w), Tok::Word(_)) if !matches!(w.as_str(), "var" | "const" | "function") => w.clone(),
                _ => break,
            };
            match hit.as_str() {
                "static" => stat = true,
                "override" => head.is_override = true,
                "final" => head.is_final = true,
                _ => head.access = hit,
            }

            self.at += 1;
        }

        if self.eat_word("function") {
            let role = match (self.peek(), self.ahead(1)) {
                (Tok::Word(w), Tok::Word(_)) if w == "get" => Role::Getter,
                (Tok::Word(w), Tok::Word(_)) if w == "set" => Role::Setter,
                _ => Role::Plain,
            };
            self.at += (role != Role::Plain) as usize;
            let func = self.function()?;
            out.members.push(MemberSrc::Method { func, stat, role, head });

            return Ok(());
        }

        head.constant = self.is_word("const");
        if self.eat_word("var") || self.eat_word("const") {
            loop {
                let n = self.word()?;
                let kind = match self.eat(":") {
                    true => Some(self.path()?),
                    false => None,
                };

                let value = match self.eat("=") {
                    true => Some(self.expr()?),
                    false => None,
                };
                out.members.push(MemberSrc::Field { name: n, stat, value, kind, head: head.clone() });
                if !self.eat(",") {
                    return self.end();
                }
            }
        }

        out.setup.extend(self.stmt()?);

        Ok(())
    }

    fn function(&mut self) -> Result<Function> {
        let fname = match self.is("(") {
            true => String::new(),
            false => self.word()?,
        };
        self.need("(")?;
        let mut params = Vec::new();
        while !self.eat(")") {
            let rest = self.eat("...");
            let mut p = Param { name: self.word()?, rest, ..Default::default() };
            if self.eat(":") {
                p.kind = Some(self.path()?);
            }

            if self.eat("=") {
                p.default = Some(self.assign()?);
            }

            params.push(p);
            if !self.eat(",") && !self.is(")") {
                return self.fail(")");
            }
        }

        let ret = match self.eat(":") {
            true => Some(self.path()?),
            false => None,
        };
        let body = match self.is("{") {
            true => self.braces()?,
            false => {
                self.end()?;

                Vec::new()
            }
        };

        Ok(Function { name: fname, params, ret, body })
    }

    fn braces(&mut self) -> Result<Vec<Stmt>> {
        self.need("{")?;
        let mut out = Vec::new();
        while !self.eat("}") {
            if *self.peek() == Tok::End {
                return self.fail("}");
            }

            out.extend(self.stmt()?);
        }

        Ok(out)
    }

    fn block(&mut self) -> Result<Vec<Stmt>> {
        match self.is("{") {
            true => self.braces(),
            false => self.stmt(),
        }
    }

    fn group(&mut self) -> Result<Expr> {
        self.need("(")?;
        let e = self.expr()?;
        self.need(")")?;

        Ok(e)
    }

    fn vars(&mut self) -> Result<Vec<Stmt>> {
        let mut out = Vec::new();
        loop {
            let n = self.word()?;
            let kind = match self.eat(":") {
                true => Some(self.path()?),
                false => None,
            };
            let value = match self.eat("=") {
                true => Some(self.assign()?),
                false => None,
            };
            out.push(Stmt::Var(n, kind, value));
            if !self.eat(",") {
                return Ok(out);
            }
        }
    }

    fn stmt(&mut self) -> Result<Vec<Stmt>> {
        if self.eat(";") {
            return Ok(Vec::new());
        }

        if self.is("{") {
            return self.braces();
        }

        let word = match self.peek() {
            Tok::Word(w) => w.clone(),
            _ => return self.plain(),
        };
        let labelled = *self.ahead(1) == Tok::Op(":");
        if labelled {
            self.at += 2;
            let n = self.label(&word);

            return self.labelled(n);
        }

        self.at += 1;
        let one = match word.as_str() {
            "var" | "const" => {
                let list = self.vars()?;
                self.end()?;

                return Ok(list);
            }
            "if" => {
                let test = self.group()?;
                let yes = self.block()?;
                let no = match self.eat_word("else") {
                    true => self.block()?,
                    false => Vec::new(),
                };

                Stmt::If(test, yes, no)
            }
            "while" => Stmt::While(None, self.group()?, self.block()?),
            "do" => {
                let body = self.block()?;
                if !self.eat_word("while") {
                    return self.fail("while");
                }

                let test = self.group()?;
                self.eat(";");

                Stmt::DoWhile(None, test, body)
            }
            "for" => self.for_loop()?,
            "switch" => self.switch()?,
            "try" => self.tries()?,
            "with" => Stmt::With(self.group()?, self.block()?),
            "tellTarget" => {
                let target = self.group()?;

                Stmt::With(call(name("tellTarget"), vec![target]), self.block()?)
            }
            "return" => {
                let bare = self.is(";") || self.is("}") || self.toks[self.at].newline;
                let value = match bare {
                    true => None,
                    false => Some(self.expr()?),
                };
                self.end()?;

                Stmt::Return(value)
            }
            "throw" => {
                let e = self.expr()?;
                self.end()?;

                Stmt::Throw(e)
            }
            "break" | "continue" => {
                let target = match self.peek().clone() {
                    Tok::Word(l) if !self.toks[self.at].newline => {
                        self.at += 1;

                        Some(self.label(&l))
                    }
                    _ => None,
                };
                self.end()?;
                match word.as_str() {
                    "break" => Stmt::Break(target),
                    _ => Stmt::Continue(target),
                }
            }
            "function" if matches!(self.peek(), Tok::Word(_)) => Stmt::Func(self.function()?),
            _ => {
                self.at -= 1;

                return self.plain();
            }
        };

        Ok(vec![one])
    }

    fn plain(&mut self) -> Result<Vec<Stmt>> {
        let mut out = vec![Stmt::Expr(self.expr()?)];
        while self.eat(",") {
            out.push(Stmt::Expr(self.expr()?));
        }

        self.end()?;

        Ok(out)
    }

    fn labelled(&mut self, n: usize) -> Result<Vec<Stmt>> {
        if self.is("{") {
            return Ok(vec![Stmt::Labeled(n, self.braces()?)]);
        }

        let mut list = self.stmt()?;
        match list.last_mut() {
            Some(Stmt::While(l, ..) | Stmt::DoWhile(l, ..) | Stmt::For(l, ..) | Stmt::Switch(l, ..) | Stmt::ForIn { label: l, .. }) => *l = Some(n),
            _ => return Ok(vec![Stmt::Labeled(n, list)]),
        }

        Ok(list)
    }

    fn for_loop(&mut self) -> Result<Stmt> {
        let each = self.eat_word("each");
        self.need("(")?;
        self.no_in = true;
        let declare = self.eat_word("var");
        let init = match (declare, self.is(";")) {
            (_, true) => Ok(Vec::new()),
            (true, _) => self.vars(),
            (false, _) => self.exprs(),
        };
        self.no_in = false;
        let init = init?;
        if self.eat_word("in") {
            let obj = self.expr()?;
            self.need(")")?;
            let (key, kind) = match init.into_iter().next() {
                Some(Stmt::Var(n, k, _)) => (name(n), k),
                Some(Stmt::Expr(e)) => (e, None),
                _ => return self.fail("a variable"),
            };

            return Ok(Stmt::ForIn { label: None, each, declare, key, kind, obj, body: self.block()? });
        }

        self.need(";")?;
        let test = match self.is(";") {
            true => lit("true"),
            false => self.expr()?,
        };
        self.need(";")?;
        let steps = match self.is(")") {
            true => Vec::new(),
            false => self.exprs()?.into_iter().filter_map(|s| match s {
                Stmt::Expr(e) => Some(e),
                _ => None,
            }).collect(),
        };
        self.need(")")?;

        Ok(Stmt::For(None, init, test, steps, self.block()?))
    }

    fn exprs(&mut self) -> Result<Vec<Stmt>> {
        let mut out = vec![Stmt::Expr(self.expr()?)];
        while self.eat(",") {
            out.push(Stmt::Expr(self.expr()?));
        }

        Ok(out)
    }

    fn switch(&mut self) -> Result<Stmt> {
        let on = self.group()?;
        self.need("{")?;
        let mut cases: Vec<Case> = Vec::new();
        while !self.eat("}") {
            let test = match self.next() {
                Tok::Word(w) if w == "case" => Some(Some(self.expr()?)),
                Tok::Word(w) if w == "default" => Some(None),
                _ => {
                    self.at -= 1;

                    None
                }
            };
            if let Some(t) = test {
                self.need(":")?;
                match cases.last_mut().filter(|c| c.body.is_empty()) {
                    Some(c) => c.tests.push(t),
                    None => cases.push(Case { tests: vec![t], body: Vec::new() }),
                }

                continue;
            }

            let body = self.stmt()?;
            match cases.last_mut() {
                Some(c) => c.body.extend(body),
                None => return self.fail("case"),
            }
        }

        Ok(Stmt::Switch(None, on, cases))
    }

    fn tries(&mut self) -> Result<Stmt> {
        let body = self.braces()?;
        let mut catches = Vec::new();
        while self.eat_word("catch") {
            self.need("(")?;
            let n = self.word()?;
            let kind = match self.eat(":") {
                true => Some(self.path()?),
                false => None,
            };
            self.need(")")?;
            catches.push(Catch { name: n, kind, body: self.braces()? });
        }

        let last = match self.eat_word("finally") {
            true => Some(self.braces()?),
            false => None,
        };

        Ok(Stmt::Try(body, catches, last))
    }

    pub fn expr(&mut self) -> Result<Expr> {
        self.assign()
    }

    fn assign(&mut self) -> Result<Expr> {
        let left = self.ternary()?;
        let op = match self.peek() {
            Tok::Op(o) if ASSIGNS.contains(o) => *o,
            _ => return Ok(left),
        };
        let fits = matches!(left, Expr::Name(_) | Expr::Member(..) | Expr::Index(..) | Expr::Call(..));
        if !fits {
            return self.fail("something that can be assigned to on the left");
        }

        self.at += 1;
        let right = self.assign()?;

        Ok(match op {
            "&&=" => assign(left.clone(), binary("&&", left, right)),
            "||=" => assign(left.clone(), binary("||", left, right)),
            _ => Expr::Assign(op, Box::new(left), Box::new(right)),
        })
    }

    fn ternary(&mut self) -> Result<Expr> {
        let test = self.binary(0)?;
        if !self.eat("?") {
            return Ok(test);
        }

        let keep = std::mem::replace(&mut self.no_in, false);
        let yes = self.assign()?;
        self.no_in = keep;
        self.need(":")?;
        let no = self.assign()?;

        Ok(Expr::Cond(Box::new(test), Box::new(yes), Box::new(no)))
    }

    fn infix(&self) -> Option<(&'static str, u8)> {
        let op = match self.peek() {
            Tok::Op(o) => *o,
            Tok::Word(w) => WORD_OPS.iter().find(|o| *o == w)?,
            _ => return None,
        };
        if op == "in" && self.no_in {
            return None;
        }

        level(op).map(|l| (op, l))
    }

    fn binary(&mut self, min: u8) -> Result<Expr> {
        let mut left = self.unary()?;
        while let Some((op, l)) = self.infix().filter(|(_, l)| *l > min) {
            self.at += 1;
            let right = self.binary(l)?;
            let op = match op {
                "and" => "&&",
                "or" => "||",
                op => op,
            };
            left = binary(op, left, right);
        }

        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        let op = match self.peek() {
            Tok::Op(o @ ("!" | "-" | "+" | "~" | "++" | "--")) => *o,
            Tok::Word(w) => match w.as_str() {
                "typeof" => "typeof",
                "delete" => "delete",
                "void" => "void",
                _ => return self.postfix(),
            },
            _ => return self.postfix(),
        };
        self.at += 1;
        let inner = self.unary()?;

        Ok(match (op, inner) {
            ("-", Expr::Int(n)) if n != 0 => Expr::Int(-n),
            ("-", Expr::Int(_)) => lit("-0"),
            ("-", Expr::Lit(s)) if s.starts_with(|c: char| c.is_ascii_digit()) || s == "Infinity" => lit(format!("-{s}")),
            ("+", e) => call(name("Number"), vec![e]),
            (op, e) => unary(op, e),
        })
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        loop {
            if self.toks[self.at].newline && matches!(self.peek(), Tok::Op("++" | "--" | "(" | "[")) {
                return Ok(e);
            }

            let op = match self.peek() {
                Tok::Op(o) => *o,
                _ => return Ok(e),
            };
            match op {
                "." | ".." => {
                    self.at += 1;
                    e = self.member(e, op)?;
                }
                "[" => {
                    self.at += 1;
                    let key = self.expr()?;
                    self.need("]")?;
                    e = Expr::Index(Box::new(e), Box::new(key));
                }
                "(" => e = call(e, self.args()?),
                ".<" => {
                    self.at += 1;
                    let kind = self.path()?;
                    self.close_generic()?;
                    e = Expr::Generic(Box::new(e), vec![name(kind)]);
                }
                "++" => {
                    self.at += 1;
                    e = Expr::Post(Box::new(e), "++");
                }
                "--" => {
                    self.at += 1;
                    e = Expr::Post(Box::new(e), "--");
                }
                _ => return Ok(e),
            }
        }
    }

    fn member(&mut self, e: Expr, op: &str) -> Result<Expr> {
        let lead = match op {
            ".." => ".",
            _ => "",
        };
        if self.eat("(") {
            let test = self.expr()?;
            self.need(")")?;

            return Ok(call(member(e, "@filter"), vec![test]));
        }

        let at = match self.eat("@") {
            true => "@",
            false => "",
        };
        let n = match self.eat("*") {
            true => "*".to_string(),
            false => self.word()?,
        };
        if self.eat("::") {
            let inner = self.word()?;

            return Ok(member(e, format!("{lead}{at}{inner}")));
        }

        Ok(member(e, format!("{lead}{at}{n}")))
    }

    fn args(&mut self) -> Result<Vec<Expr>> {
        self.need("(")?;
        let keep = std::mem::replace(&mut self.no_in, false);
        let mut out = Vec::new();
        while !self.eat(")") {
            out.push(self.assign()?);
            if !self.eat(",") && !self.is(")") {
                return self.fail(")");
            }
        }

        self.no_in = keep;

        Ok(out)
    }

    fn primary(&mut self) -> Result<Expr> {
        let line = self.at;
        Ok(match self.next() {
            Tok::Num(s) => number(&s).ok_or_else(|| anyhow!("line {}: bad number {s}", self.toks[line].line))?,
            Tok::Text(s) => Expr::Str(s),
            Tok::Op("(") => {
                let keep = std::mem::replace(&mut self.no_in, false);
                let e = self.expr()?;
                self.no_in = keep;
                self.need(")")?;

                e
            }
            Tok::Op("[") => {
                let mut list = Vec::new();
                while !self.eat("]") {
                    list.push(self.assign()?);
                    if !self.eat(",") && !self.is("]") {
                        return self.fail("]");
                    }
                }

                Expr::Array(list)
            }
            Tok::Op("{") => self.object()?,
            Tok::Op("@") => name(format!("@{}", self.word()?)),
            Tok::Word(w) => match w.as_str() {
                "function" => Expr::Func(Box::new(self.function()?)),
                "new" => self.new_expr()?,
                "true" | "false" | "null" | "undefined" | "NaN" | "Infinity" => lit(w),
                _ if self.eat("::") => name(self.word()?),
                _ => name(w),
            },
            _ => {
                self.at = line;

                return self.fail("an expression");
            }
        })
    }

    fn object(&mut self) -> Result<Expr> {
        let mut list = Vec::new();
        while !self.eat("}") {
            let key = match self.next() {
                Tok::Word(s) | Tok::Text(s) | Tok::Num(s) => Expr::Str(s),
                _ => {
                    self.at -= 1;

                    return self.fail("a key");
                }
            };
            self.need(":")?;
            list.push((key, self.assign()?));
            if !self.eat(",") && !self.is("}") {
                return self.fail("}");
            }
        }

        Ok(Expr::Object(list))
    }

    fn new_expr(&mut self) -> Result<Expr> {
        let mut target = self.primary()?;
        loop {
            if self.eat(".") {
                target = member(target, self.word()?);
                continue;
            }

            if self.eat("[") {
                let key = self.expr()?;
                self.need("]")?;
                target = Expr::Index(Box::new(target), Box::new(key));
                continue;
            }

            if self.eat(".<") {
                let kind = self.path()?;
                self.close_generic()?;
                target = Expr::Generic(Box::new(target), vec![name(kind)]);
                continue;
            }

            break;
        }

        let args = match self.is("(") {
            true => self.args()?,
            false => Vec::new(),
        };

        Ok(Expr::New(Box::new(target), args))
    }
}

fn number(s: &str) -> Option<Expr> {
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        return i64::from_str_radix(h, 16).ok().map(Expr::Int);
    }

    if let Ok(n) = s.parse::<i64>()
        && n.abs() < 1 << 53
    {
        return Some(Expr::Int(n));
    }

    let v = s.parse::<f64>().ok()?;

    Some(lit(super::print::number(v)))
}

pub fn parse(src: &str) -> Result<Source> {
    Parser::new(src)?.source()
}
