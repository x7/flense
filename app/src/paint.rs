use egui::text::LayoutJob;
use egui::{Color32, FontId};

use crate::theme::{LEAD, MONO, Syntax, Theme};

const WORDS: &[&str] = &[
    "var", "const", "function", "class", "interface", "extends", "implements", "package", "import", "if", "else", "for", "each", "while", "do", "switch", "case", "default", "break", "continue", "return", "new", "delete", "typeof", "instanceof", "in",
    "is", "as", "with", "try", "catch", "finally", "throw", "get", "set", "this", "super", "namespace", "use", "on", "onClipEvent",
];
const MODIFIERS: &[&str] = &["public", "private", "protected", "internal", "static", "final", "override", "dynamic", "native"];
const VALUES: &[&str] = &["true", "false", "null", "undefined", "NaN", "Infinity"];
const NATIVES: &[&str] = &["int", "uint", "void", "Number", "String", "Boolean", "Array", "Object", "Function", "Vector", "Class", "XML", "XMLList", "Date", "RegExp", "Error", "Math"];

pub fn is_iface(name: &str) -> bool {
    let mut c = name.chars();
    let (a, b) = (c.next(), c.next());

    a == Some('I') && b.is_some_and(|b| b.is_ascii_uppercase()) && name.bytes().any(|b| b.is_ascii_lowercase())
}

fn is_const(w: &str) -> bool {
    w.len() > 1 && w.bytes().any(|b| b.is_ascii_uppercase()) && w.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'$')
}

fn token_end(b: &[u8], i: usize, pcode: bool) -> usize {
    let from = |start: usize, f: &dyn Fn(u8) -> bool| (start..b.len()).find(|j| !f(b[*j])).unwrap_or(b.len());
    match b[i] {
        b'/' if b.get(i + 1) == Some(&b'/') => from(i, &|c| c != b'\n'),
        b';' if pcode => from(i, &|c| c != b'\n'),
        b'/' if b.get(i + 1) == Some(&b'*') => b[i + 2..].windows(2).position(|w| w == b"*/").map(|p| i + p + 4).unwrap_or(b.len()),
        q @ (b'"' | b'\'') => {
            let mut j = i + 1;
            while j < b.len() && b[j] != q && b[j] != b'\n' {
                j += 1 + (b[j] == b'\\') as usize;
            }

            (j + 1).min(b.len())
        }
        c if word_byte(c) || c >= 0x80 => from(i, &|c| word_byte(c) || c >= 0x80),
        _ => i + 1,
    }
}

fn word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$')
}

#[derive(Default)]
struct Reader<'a> {
    last: &'a str,
    sign: u8,
    path: bool,
    waiting: bool,
    parens: usize,
    names: Vec<&'a str>,
    braces: usize,
    scopes: Vec<(usize, Vec<&'a str>)>,
}

impl<'a> Reader<'a> {
    fn symbol(&mut self, c: u8) {
        match c {
            b'(' if self.waiting || self.parens > 0 => {
                self.parens += 1;
                self.waiting = false;
            }
            b')' if self.parens > 0 => self.parens -= 1,
            b'{' => {
                self.braces += 1;
                if self.parens == 0 && !self.names.is_empty() {
                    self.scopes.push((self.braces, std::mem::take(&mut self.names)));
                }
            }
            b'}' => {
                self.scopes.retain(|s| s.0 < self.braces);
                self.braces = self.braces.saturating_sub(1);
            }
            b';' if self.parens == 0 => self.names.clear(),
            _ => {}
        }

        self.path &= !matches!(c, b'\n' | b'{' | b';');
        if !c.is_ascii_whitespace() {
            self.sign = c;
            self.last = "";
        }
    }

    fn word(&mut self, code: &Syntax, w: &'a str, next: Option<u8>) -> Color32 {
        let color = self.color(code, w, next);
        self.path |= matches!(w, "package" | "import");
        self.waiting |= w == "function";
        self.last = w;
        self.sign = 0;

        color
    }

    fn color(&mut self, code: &Syntax, w: &'a str, next: Option<u8>) -> Color32 {
        let first = w.as_bytes()[0];
        let member = self.sign == b'.';
        if first.is_ascii_digit() {
            return code.value;
        }

        if self.parens == 1 && matches!(self.sign, b'(' | b',' | b'.') {
            self.names.push(w);

            return code.param;
        }

        if !member && WORDS.contains(&w) {
            return code.word;
        }

        if !member && MODIFIERS.contains(&w) {
            return code.modifier;
        }

        if NATIVES.contains(&w) {
            return code.native;
        }

        if VALUES.contains(&w) || is_const(w) {
            return code.value;
        }

        if !member && self.scopes.iter().any(|s| s.1.contains(&w)) {
            return code.param;
        }

        if is_iface(w) {
            return code.iface;
        }

        if first.is_ascii_uppercase() && w.len() > 1 {
            return code.kind;
        }

        if self.path {
            return code.path;
        }

        match (next == Some(b'('), member) {
            (true, _) => code.call,
            (_, true) => code.prop,
            _ => code.text,
        }
    }
}

struct Out<'a> {
    job: LayoutJob,
    text: &'a str,
    from: usize,
    ink: Color32,
}

impl Out<'_> {
    fn flush(&mut self, to: usize, next: Color32) {
        if to > self.from {
            let format = egui::TextFormat { font_id: FontId::monospace(MONO), color: self.ink, line_height: Some(LEAD), ..Default::default() };
            self.job.append(&self.text[self.from..to], 0.0, format);
        }

        self.from = to;
        self.ink = next;
    }
}

pub fn highlight(th: &Theme, text: &str, pcode: bool) -> LayoutJob {
    let b = text.as_bytes();
    let code = &th.code;
    let job = LayoutJob { wrap: egui::text::TextWrapping::no_max_width(), ..Default::default() };
    let mut out = Out { job, text, from: 0, ink: code.text };
    let mut read = Reader::default();
    let (mut i, mut fresh) = (0, true);
    while i < b.len() {
        let mut end = token_end(b, i, pcode);
        while !text.is_char_boundary(end) {
            end += 1;
        }

        let part = &text[i..end];
        let wordy = word_byte(b[i]) || b[i] >= 0x80;
        let next = b.get(end).copied();
        let op = pcode && fresh && next != Some(b':');
        let color = match b[i] {
            _ if part.starts_with("//") || part.starts_with("/*") || (pcode && part.starts_with(';')) => code.note,
            b'"' | b'\'' => code.string,
            _ if wordy && op && i > 0 && b[i - 1] == b'.' => code.modifier,
            _ if wordy && op => code.kind,
            _ if wordy => read.word(code, part, next),
            c => {
                read.symbol(c);

                code.mark
            }
        };
        fresh = part == "\n" || (fresh && !wordy);
        if color != out.ink && !b[i].is_ascii_whitespace() {
            out.flush(i, color);
        }

        i = end;
    }

    out.flush(b.len(), code.text);
    if b.is_empty() {
        let format = egui::TextFormat { font_id: FontId::monospace(MONO), line_height: Some(LEAD), ..Default::default() };
        out.job.append("", 0.0, format);
    }

    out.job
}

pub fn depths(text: &str) -> Vec<u8> {
    let lead = |l: &str| l.bytes().take_while(|b| *b == b' ').count() / 4 + l.bytes().take_while(|b| *b == b'\t').count();
    let mut out: Vec<Option<u8>> = text.split('\n').map(|l| (!l.trim().is_empty()).then(|| lead(l).min(40) as u8)).collect();
    let mut below = 0;
    let mut under = vec![0; out.len()];
    for (i, d) in out.iter().enumerate().rev() {
        below = d.unwrap_or(below);
        under[i] = below;
    }

    let mut above = 0;
    for (d, under) in out.iter_mut().zip(under) {
        above = d.unwrap_or(above);
        *d = Some(d.unwrap_or(above.min(under)));
    }

    out.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ink(src: &str, want: &str, nth: usize) -> Color32 {
        let th = Theme::dark();
        let job = highlight(&th, src, false);
        let at = src.match_indices(want).nth(nth).expect("the word is in the source").0;

        job.sections.iter().find(|s| s.byte_range.start.0 <= at && at < s.byte_range.end.0).expect("every byte has a colour").format.color
    }

    #[test]
    fn colours_follow_meaning() {
        let c = Theme::dark().code;
        let src = "package a.b {\n public class Hero extends IThing {\n  function hit(power:int, by:Foe):void {\n   this.power = power * MAX_HIT;\n   go(by);\n  }\n  var power:String;\n }\n}";
        assert_eq!(ink(src, "public", 0), c.modifier);
        assert_eq!(ink(src, "class", 0), c.word);
        assert_eq!(ink(src, "Hero", 0), c.kind);
        assert_eq!(ink(src, "IThing", 0), c.iface);
        assert_eq!(ink(src, "hit", 0), c.call);
        assert_eq!(ink(src, "int", 0), c.native);
        assert_eq!(ink(src, "power", 0), c.param);
        assert_eq!(ink(src, "power", 1), c.prop);
        assert_eq!(ink(src, "power", 2), c.param);
        assert_eq!(ink(src, "power", 3), c.text);
        assert_eq!(ink(src, "MAX_HIT", 0), c.value);
        assert_eq!(ink(src, "by", 1), c.param);
    }

    #[test]
    fn blank_lines_keep_their_guides() {
        assert_eq!(depths("a\n    b\n\n        c\n\nd"), [0, 1, 1, 2, 0, 0]);
    }
}
