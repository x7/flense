mod common;

use common::{empty_class, movie};
use flense_core::document::Document;
use flense_core::edit::abc_bytes;
use flense_core::script::index::Scripts;
use swf::{DoAbc2, DoAbc2Flag, Tag};

fn start() -> Document {
    let data = abc_bytes(&empty_class()).unwrap();
    let abc = DoAbc2 { flags: DoAbc2Flag::empty(), name: "x".into(), data: &data };

    movie(&[Tag::FileAttributes(swf::FileAttributes::IS_ACTION_SCRIPT_3), Tag::DoAbc2(abc), Tag::ShowFrame])
}

fn text_of(doc: &Document, path: &str) -> String {
    let doc = Document::from_bytes(&doc.path, &doc.to_bytes(swf::Compression::None).unwrap()).unwrap();
    let scripts = Scripts::of(&doc);
    let s = scripts.list.iter().find(|s| s.path == path).unwrap_or_else(|| panic!("no {path}"));

    scripts.source(&doc, s).unwrap()
}

fn put(doc: &mut Document, path: &str, text: &str) -> anyhow::Result<()> {
    let scripts = Scripts::of(doc);
    let s = scripts.list.iter().find(|s| s.path == path).unwrap();

    doc.put_source(&scripts, s, text)
}

const SHAPE: &str = "package game {
    public interface Thing extends Base {
        function get size():int;

        function grow(by:int = 2):Boolean;
    }
}
";
const BASE: &str = "package game {
    public interface Base {
        function name():String;
    }
}
";
const BOX: &str = "package game {
    import flash.display.Sprite;

    public class Box extends Sprite implements Thing {
        public static const LIMIT:int = 5;
        private var count:int = 1;

        public function Box() {
            super();
        }

        public function get size():int {
            return count;
        }

        public function grow(by:int = 2):Boolean {
            count += by;
            return count > LIMIT;
        }

        public function name():String {
            return \"box\";
        }
    }
}
";

fn add(doc: &mut Document, text: &str) -> String {
    let scripts = Scripts::of(doc);

    doc.add_class(&scripts, text).unwrap()
}

#[test]
fn classes_and_interfaces_can_be_added() {
    let mut doc = start();
    assert_eq!(add(&mut doc, BASE), "game/Base");
    add(&mut doc, SHAPE);
    add(&mut doc, BOX);
    assert_eq!(text_of(&doc, "game/Thing"), SHAPE);
    assert_eq!(text_of(&doc, "game/Box"), BOX);
    let scripts = Scripts::of(&doc);
    assert!(doc.add_class(&scripts, BOX).is_err());
}

#[test]
fn parents_and_interfaces_change() {
    let mut doc = start();
    add(&mut doc, BASE);
    add(&mut doc, SHAPE);
    add(&mut doc, BOX);
    let next = BOX.replace("Sprite", "MovieClip").replace("implements Thing", "implements Thing, Base");
    put(&mut doc, "game/Box", &next).unwrap();
    assert_eq!(text_of(&doc, "game/Box"), next);
    let more = SHAPE.replace("    }\n}", "\n        function shrink(to:Number):void;\n    }\n}");
    put(&mut doc, "game/Thing", &more).unwrap();
    assert_eq!(text_of(&doc, "game/Thing"), more);
}

#[test]
fn classes_move_everywhere() {
    let mut doc = start();
    add(&mut doc, BASE);
    add(&mut doc, SHAPE);
    add(&mut doc, BOX);
    let user = "package {
    import game.Box;

    public class User {
        public var held:Box = null;

        public function User() {
            super();
            held = new Box();
            trace(held.grow(Box.LIMIT));
        }
    }
}
";
    add(&mut doc, user);
    assert_eq!(text_of(&doc, "User"), user);
    let next = BOX.replace("package game", "package things").replace("Box", "Crate").replace("import flash.display.Sprite;", "import flash.display.Sprite;\n    import game.Thing;");
    put(&mut doc, "game/Box", &next).unwrap();
    assert_eq!(text_of(&doc, "things/Crate"), next);
    assert_eq!(text_of(&doc, "User"), user.replace("game.Box", "things.Crate").replace("Box", "Crate"));
}

#[test]
fn modifiers_change() {
    let mut doc = start();
    add(&mut doc, BASE);
    add(&mut doc, SHAPE);
    add(&mut doc, BOX);
    let next = BOX.replace("private var count", "protected var count").replace("public function name", "final public function name");
    put(&mut doc, "game/Box", &next).unwrap();
    assert_eq!(text_of(&doc, "game/Box"), next);
}

#[test]
fn xml_filters_survive() {
    let mut doc = start();
    let text = "package {
    public class Data {
        public function Data() {
            super();
        }

        public function pick(list:XML, id:String):XMLList {
            return list.item.(@id == id);
        }
    }
}
";
    add(&mut doc, text);
    assert_eq!(text_of(&doc, "Data"), text);
}

#[test]
fn symbols_get_classes() {
    let mut doc = start();
    let id = doc.add_sprite().unwrap();
    doc.set_name(id, "art.Hero").unwrap();
    assert!(text_of(&doc, "art/Hero").contains("class Hero extends MovieClip"));
    assert_eq!(doc.names.get(&id).map(String::as_str), Some("art.Hero"));
    doc.set_name(id, "art.Villain").unwrap();
    assert_eq!(doc.names.get(&id).map(String::as_str), Some("art.Villain"));
    assert!(text_of(&doc, "art/Villain").contains("function Villain()"));
}

#[test]
fn old_classes_can_be_added() {
    let mut doc = movie(&[Tag::ShowFrame]);
    let path = add(&mut doc, "class tools.Pen {\n    var ink = 3;\n\n    function Pen() {\n        this.ink = 4;\n    }\n}\n");
    assert_eq!(path, "tools/Pen");
    let text = text_of(&doc, "tools/Pen");
    assert!(text.contains("class tools.Pen") && text.contains("this.ink = 4;"), "{text}");
    doc.add_action(None, 0).unwrap();
    put(&mut doc, "frame_1/DoAction", "stop();\n").unwrap();
    assert_eq!(text_of(&doc, "frame_1/DoAction"), "stop();\n");
}

fn placed(depth: u16, code: &[u8]) -> Tag<'_> {
    let record = swf::ClipAction { events: swf::ClipEventFlag::LOAD, key_code: None, action_data: code };

    Tag::PlaceObject(Box::new(swf::PlaceObject {
        version: 2,
        action: swf::PlaceObjectAction::Place(5),
        depth,
        matrix: None,
        color_transform: None,
        ratio: None,
        name: None,
        clip_depth: None,
        class_name: None,
        filters: None,
        background_color: None,
        blend_mode: None,
        clip_actions: Some(swf::ClipActions { all_event_flags: swf::ClipEventFlag::LOAD, records: vec![record] }),
        has_image: false,
        is_bitmap_cached: None,
        is_visible: None,
        amf_data: None,
    }))
}

#[test]
fn twins_keep_their_own_scripts() {
    let sprite = Tag::DefineSprite(swf::Sprite { id: 5, num_frames: 1, tags: vec![Tag::ShowFrame] });
    let codes = [1, 2].map(|n| flense_core::script::pcode2::assemble(10, &format!("Push {n}\nTrace\nEnd\n")).unwrap());
    let doc = movie(&[sprite, placed(1, &codes[0]), placed(2, &codes[1]), Tag::ShowFrame]);

    assert!(text_of(&doc, "frame_1/sprite_5/onClipEvent(load)").contains("trace(1);"));
    assert!(text_of(&doc, "frame_1/sprite_5_2/onClipEvent(load)").contains("trace(2);"));
}
