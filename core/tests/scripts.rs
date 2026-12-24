mod common;

use std::path::Path;

use common::{empty_class, movie};
use flense_core::document::Document;
use flense_core::edit::abc_bytes;
use flense_core::script::index::{Scripts, action_bytes};
use flense_core::script::pcode2;
use swf::{Compression, DoAbc2, DoAbc2Flag, FileAttributes, SwfStr, Tag};

const LANGUAGE: &str = include_str!("data/Language.as");

fn as3_movie() -> Document {
    let data = abc_bytes(&empty_class()).unwrap();
    let abc = DoAbc2 { flags: DoAbc2Flag::LAZY_INITIALIZE, name: SwfStr::from_utf8_str("main"), data: &data };

    movie(&[Tag::FileAttributes(FileAttributes::IS_ACTION_SCRIPT_3), Tag::DoAbc2(abc), Tag::ShowFrame])
}

fn apply(doc: &mut Document, text: &str) -> anyhow::Result<String> {
    let scripts = Scripts::of(doc);
    doc.put_source(&scripts, &scripts.list[0], text)?;
    let fresh = Scripts::of(doc);

    fresh.source(doc, &fresh.list[0])
}

#[test]
fn as3_settles_after_one_pass() {
    let mut doc = as3_movie();
    let first = apply(&mut doc, LANGUAGE).unwrap();
    let scripts = Scripts::of(&doc);
    let s = &scripts.list[0];
    let again = scripts.reprint_class(s, &scripts.patched(&doc, s, &first, true).unwrap());

    assert_eq!(first, again);
}

#[test]
fn as3_survives_saving() {
    let mut doc = as3_movie();
    let first = apply(&mut doc, LANGUAGE).unwrap();
    let saved = Document::from_bytes(Path::new("saved.swf"), &doc.to_bytes(Compression::Zlib).unwrap()).unwrap();
    let scripts = Scripts::of(&saved);

    assert_eq!(scripts.source(&saved, &scripts.list[0]).unwrap(), first);
}

#[test]
fn catch_and_finally_keep_their_meaning() {
    let mut doc = as3_movie();
    let text = apply(&mut doc, LANGUAGE).unwrap();

    assert!(text.contains("out += \"A\" + e.message;"));
    assert!(text.contains("} finally {"));
    assert!(!text.contains("slot1"));
}

#[test]
fn as3_refuses_what_it_cannot_do() {
    let mut doc = as3_movie();
    let wrong = [
        LANGUAGE.replace("extends MovieClip", "extends Sprite"),
        LANGUAGE.replace("private var count:int", "private var count:Missing"),
        LANGUAGE.replace("return this.secret * 2;", "return this.secret * ;"),
    ];
    for w in wrong {
        assert!(apply(&mut doc, &w).is_err());
    }
}

#[test]
fn as2_keeps_its_source() {
    let mut doc = movie(&[Tag::DoAction(&[0]), Tag::ShowFrame]);
    let text = "var total = 0;\nfor(var i = 0; i < 10; i++) {\n    if(i % 2 == 0) {\n        total += i;\n    }\n}\n_root.box.onRelease = function() {\n    this._x += 5;\n};\n";
    let once = apply(&mut doc, text).unwrap();

    assert_eq!(apply(&mut doc, &once).unwrap(), once);
    assert!(once.contains("total += i;") && once.contains("onRelease = function()"));
}

#[test]
fn as2_register_post_increment_reads_the_old_value() {
    let mut doc = movie(&[Tag::DoAction(&[0]), Tag::ShowFrame]);
    let text = "function fill(list) {\n    var _loc1_ = 0;\n    var _loc2_ = list.length;\n    while(_loc2_--) {\n        list[_loc1_++] = _loc2_;\n    }\n    return _loc1_;\n}\n";

    assert_eq!(apply(&mut doc, text).unwrap(), text);
}

#[test]
fn adding_one_is_not_turned_into_a_count() {
    let mut doc = movie(&[Tag::DoAction(&[0]), Tag::ShowFrame]);
    let text = "var label = \"5\";\nlabel += 1;\n_root.box.title += 1;\nvar count = 0;\ncount++;\n";

    assert_eq!(apply(&mut doc, text).unwrap(), text);

    let mut doc = as3_movie();
    let text = apply(&mut doc, &LANGUAGE.replace("out += \"f\";", "out += 1;")).unwrap();

    assert!(text.contains("out += 1;") && !text.contains("out++"));
}

#[test]
fn load_variables_keeps_its_target() {
    let load = |target: &str, flags: u8| format!("ConstantPool \"data.txt\" {target}\nPush \"data.txt\" {target}\nGetUrl2 {flags}\nEnd\n");
    let cases = [
        (load("\"_root.form\"", 192), "loadVariables(\"data.txt\",\"_root.form\");\n"),
        (load("\"_root.form\"", 194), "loadVariables(\"data.txt\",\"_root.form\",\"POST\");\n"),
        (load("\"_level2\"", 129), "loadVariablesNum(\"data.txt\",2,\"GET\");\n"),
        (load("\"_level\" \"n\"", 128).replace("GetUrl2", "GetVariable\nStringAdd\nGetUrl2"), "loadVariablesNum(\"data.txt\",n);\n"),
        (load("\"_root.form\"", 64), "loadMovie(\"data.txt\",\"_root.form\");\n"),
    ];
    for (code, want) in cases {
        let data = pcode2::assemble(10, &code).unwrap();
        let mut doc = movie(&[Tag::DoAction(&data), Tag::ShowFrame]);
        let scripts = Scripts::of(&doc);
        let text = scripts.source(&doc, &scripts.list[0]).unwrap();
        doc.put_source(&scripts, &scripts.list[0], &text).unwrap();
        let back = action_bytes(&doc, &scripts.list[0].spot).unwrap();

        assert_eq!(text.replace(", ", ","), want);
        assert_eq!(pcode2::disassemble(10, &back), pcode2::disassemble(10, &data));
    }
}

#[test]
fn capitalized_calls_are_not_turned_into_casts() {
    let call = |code: &str| format!("ConstantPool \"ShowMenu\" \"player\" \"hud\" \"Show\" \"game\" \"Enemy\" \"target\" \"foe\"\n{code}\nEnd\n");
    let cases = [
        (call("Push 2 1 \"ShowMenu\"\nCallFunction\nPop"), "ShowMenu(2);\n"),
        (call("Push 3 1 \"player\"\nGetVariable\nPush \"hud\"\nGetMember\nPush \"Show\"\nCallMethod\nPop"), "player.hud.Show(3);\n"),
        (call("Push \"foe\" \"Enemy\"\nGetVariable\nPush \"target\"\nGetVariable\nCastOp\nDefineLocal"), "var foe = Enemy(target);\n"),
        (call("Push \"foe\" \"game\"\nGetVariable\nPush \"Enemy\"\nGetMember\nPush \"target\"\nGetVariable\nCastOp\nDefineLocal"), "var foe = game.Enemy(target);\n"),
    ];
    for (code, want) in cases {
        let data = pcode2::assemble(10, &code).unwrap();
        let mut doc = movie(&[Tag::DoAction(&data), Tag::ShowFrame]);
        let scripts = Scripts::of(&doc);
        let text = scripts.source(&doc, &scripts.list[0]).unwrap();
        doc.put_source(&scripts, &scripts.list[0], &text).unwrap();
        let back = action_bytes(&doc, &scripts.list[0].spot).unwrap();
        let ops = |data: &[u8]| pcode2::disassemble(10, data).lines().filter(|l| !l.contains("ConstantPool")).collect::<Vec<_>>().join("\n");

        assert_eq!(text, want);
        assert_eq!(ops(&back), ops(&data));
    }
}

#[test]
fn new_casts_need_a_known_class() {
    let casts = |text: &str| {
        let mut doc = movie(&[Tag::DoAction(&[0]), Tag::ShowFrame]);
        apply(&mut doc, text).unwrap();
        let spot = Scripts::of(&doc).list[0].spot.clone();

        pcode2::disassemble(10, &action_bytes(&doc, &spot).unwrap()).matches("CastOp").count()
    };

    assert_eq!(casts("ShowMenu(2);\nplayer.hud.Show(3);\n"), 0);
    assert_eq!(casts("var a = MovieClip(b);\n"), 1);
    assert_eq!(casts("import game.Enemy;\nvar a = Enemy(b);\n"), 1);
    assert_eq!(casts("var a = Enemy(b);\nvar c = new Enemy();\n"), 1);

    let mut doc = movie(&[Tag::DoAction(&[0]), Tag::ShowFrame]);
    doc.add_class(&Scripts::of(&doc), "class game.Enemy {\n}\n").unwrap();
    let scripts = Scripts::of(&doc);
    let s = scripts.list.iter().find(|s| s.path.contains("DoAction")).unwrap();
    doc.put_source(&scripts, s, "var a = game.Enemy(b);\nvar c = game.Boss(b);\n").unwrap();
    let code = pcode2::disassemble(10, &action_bytes(&doc, &s.spot).unwrap());

    assert_eq!((code.matches("CastOp").count(), code.matches("CallMethod").count()), (1, 1));
}
