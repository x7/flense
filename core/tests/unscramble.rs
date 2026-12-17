mod common;

use common::movie;
use flense_core::document::Document;
use flense_core::script::index::Scripts;
use flense_core::script::{compile2, pcode2};
use swf::{DoAbc2, DoAbc2Flag, Tag};

fn cleaned(code: &str) -> String {
    let data = pcode2::assemble(10, code).unwrap();
    let mut doc = movie(&[Tag::DoAction(&data), Tag::ShowFrame]);
    let scripts = Scripts::of(&doc);
    doc.unscramble(&scripts).unwrap();
    let doc = Document::from_bytes(&doc.path, &doc.to_bytes(swf::Compression::None).unwrap()).unwrap();
    let scripts = Scripts::of(&doc);

    scripts.source(&doc, &scripts.list[0]).unwrap()
}

#[test]
fn fixed_tests_and_junk_bytes_go_away() {
    let code = r#"
    Push 3 5
    Less2
    Not
    If bad
    Jump good
bad:
    Bytes 96 ff 12 00
good:
    Push "hello"
    Trace
    Push true
    If done
    Push "never"
    Trace
done:
    End
"#;
    assert_eq!(cleaned(code), "trace(\"hello\");\n");
}

#[test]
fn jumps_into_the_middle_are_followed() {
    let code = r#"
    Push true
    If inside
    Bytes 96 04 00
inside:
    Push "a"
    Trace
    End
"#;
    assert_eq!(cleaned(code), "trace(\"a\");\n");
}

#[test]
fn state_machines_unwind() {
    let code = r#"
    Push "\x01" 2
    SetVariable
loop:
    Push "\x01"
    GetVariable
    Push 1
    Equals2
    If one
    Push "\x01"
    GetVariable
    Push 2
    Equals2
    If two
    Push "\x01"
    GetVariable
    Push 3
    Equals2
    If three
    Jump out
one:
    Push "second"
    Trace
    Push "\x01" 3
    SetVariable
    Jump loop
two:
    Push "first"
    Trace
    Push "\x01" 1
    SetVariable
    Jump loop
three:
    Push "third"
    Trace
out:
    End
"#;
    assert_eq!(cleaned(code), "trace(\"first\");\ntrace(\"second\");\ntrace(\"third\");\n");
}

#[test]
fn honest_code_is_left_alone() {
    let source = "var i = 0;\nwhile(i < 10) {\n    if(i == 3) {\n        trace(\"three\");\n    } else {\n        trace(i);\n    }\n    i++;\n}\nvar ok = false;\nif(i > 5) {\n    ok = true;\n}\nif(ok) {\n    stop();\n}\n";
    let data = compile2::compile(10, source).unwrap();
    let mut doc = movie(&[Tag::DoAction(&data), Tag::ShowFrame]);
    let before = doc.to_bytes(swf::Compression::None).unwrap();
    let scripts = Scripts::of(&doc);
    assert_eq!(doc.unscramble(&scripts).unwrap().changed, 0);
    assert_eq!(doc.to_bytes(swf::Compression::None).unwrap(), before);
}

const SCRAMBLED: &str = "
.maxstack 3
.locals 4
.initscope 1
.maxscope 3
    getlocal0
    pushscope
    pushtrue
    setlocal2
    pushfalse
    setlocal3
    getlocal3
    iftrue junk
    getlocal2
    iffalse junk
    jump start
junk:
    byte 0xff
    byte 0xfe
start:
    pushbyte 1
    setlocal1
top:
    getlocal1
    pushbyte 1
    ifeq one
    getlocal1
    pushbyte 2
    ifeq two
    getlocal1
    pushbyte 3
    ifeq three
    jump junk
two:
    pushbyte 3
    setlocal1
    getlocal2
    iftrue top
    jump junk
one:
    pushbyte 2
    setlocal1
    jump top
three:
    pushstring \"done\"
    returnvalue
";

#[test]
fn classes_unscramble() {
    let data = flense_core::edit::abc_bytes(&common::empty_class()).unwrap();
    let abc = DoAbc2 { flags: DoAbc2Flag::empty(), name: "x".into(), data: &data };
    let mut doc = movie(&[Tag::DoAbc2(abc), Tag::ShowFrame]);
    let scripts = Scripts::of(&doc);
    let plain = scripts.source(&doc, &scripts.list[0]).unwrap();
    let end = plain.trim_end().rfind("}").and_then(|e| plain[..e].trim_end().rfind("}")).unwrap();
    let body = "\n        public function run():String {\n            return \"done\";\n        }\n";
    let with = format!("{}{body}{}", &plain[..end], &plain[end..]);
    doc.put_source(&scripts, &scripts.list[0], &with).unwrap();
    let scripts = Scripts::of(&doc);
    let before = scripts.source(&doc, &scripts.list[0]).unwrap();
    let run = scripts.pcode(&doc, &scripts.list[0]).unwrap().into_iter().find(|(n, ..)| n.contains("run")).unwrap();
    doc.put_pcode(&scripts, &scripts.list[0], run.1, SCRAMBLED).unwrap();
    let scripts = Scripts::of(&doc);
    assert_ne!(scripts.source(&doc, &scripts.list[0]).unwrap(), before);
    assert_eq!(doc.unscramble(&scripts).unwrap().changed, 1);
    let scripts = Scripts::of(&doc);
    assert_eq!(scripts.source(&doc, &scripts.list[0]).unwrap(), before);
    let code = scripts.pcode(&doc, &scripts.list[0]).unwrap().into_iter().find(|(n, ..)| n.contains("run")).unwrap().2;
    assert!(!code.contains("byte 0x") && !code.contains("iftrue"), "{code}");
}

#[test]
fn code_hidden_in_another_tag_is_found() {
    let hidden = r#"
    Push true
    If real
    ConstantPool "wrong"
real:
    ConstantPool "right"
    Push const:0
    Trace
"#;
    let mut body = pcode2::assemble(10, hidden).unwrap();
    body.pop_if(|b| *b == 0);
    body.extend([0x99, 2, 0, 7, 0]);
    let back = -(body.len() as i16) - 7;
    let mut script = vec![0x99, 2, 0];
    script.extend(back.to_le_bytes());
    script.push(0);
    let mut doc = movie(&[Tag::Unknown { tag_code: 253, data: &body }, Tag::DoAction(&script), Tag::ShowFrame]);
    let scripts = Scripts::of(&doc);
    assert_eq!(scripts.source(&doc, &scripts.list[0]).unwrap(), "trace(\"right\");\n");

    doc.unscramble(&scripts).unwrap();
    let doc = Document::from_bytes(&doc.path, &doc.to_bytes(swf::Compression::None).unwrap()).unwrap();
    assert_eq!(scripts.source(&doc, &scripts.list[0]).unwrap(), "trace(\"right\");\n");
}
