#![allow(dead_code)]

use std::path::Path;

use flense_core::document::Document;
use swf::avm2::types::{AbcFile, Class, ConstantPool, Index, Instance, Method, MethodBody, MethodFlags, Multiname, Namespace, Script, Trait, TraitKind};
use swf::{Compression, Fixed8, Header, Rectangle, Tag, Twips};

pub fn movie(tags: &[Tag]) -> Document {
    let stage = Rectangle { x_min: Twips::ZERO, x_max: Twips::from_pixels(100.0), y_min: Twips::ZERO, y_max: Twips::from_pixels(100.0) };
    let header = Header { compression: Compression::None, version: 10, stage_size: stage, frame_rate: Fixed8::from_f32(24.0), num_frames: 1 };
    let mut out = Vec::new();
    swf::write_swf(&header, tags, &mut out).unwrap();

    Document::from_bytes(Path::new("test.swf"), &out).unwrap()
}

fn body(method: u32, scope: u32) -> MethodBody {
    MethodBody { method: Index::new(method), max_stack: 1, num_locals: 1, init_scope_depth: scope, max_scope_depth: scope + 1, code: vec![0xd0, 0x30, 0x47], exceptions: Vec::new(), traits: Vec::new() }
}

pub fn empty_class() -> AbcFile {
    let text = |s: &str| s.as_bytes().to_vec();
    let named = |space: u32, name: u32| Multiname::QName { namespace: Index::new(space), name: Index::new(name) };
    let plain = |i: u32| Method { name: Index::new(0), params: Vec::new(), return_type: Index::new(0), flags: MethodFlags::empty(), body: Some(Index::new(i)) };
    let holder = Trait { name: Index::new(1), kind: TraitKind::Class { slot_id: 1, class: Index::new(0) }, metadata: Vec::new(), is_final: false, is_override: false };

    AbcFile {
        major_version: 46,
        minor_version: 16,
        constant_pool: ConstantPool {
            ints: Vec::new(),
            uints: Vec::new(),
            doubles: Vec::new(),
            strings: vec![text("featureStory_fla"), text("MainTimeline"), text("flash.display"), text("MovieClip")],
            namespaces: vec![Namespace::Package(Index::new(1)), Namespace::Package(Index::new(3))],
            namespace_sets: Vec::new(),
            multinames: vec![named(1, 2), named(2, 4)],
        },
        methods: (0..3).map(plain).collect(),
        metadata: Vec::new(),
        instances: vec![Instance { name: Index::new(1), super_name: Index::new(2), is_sealed: false, is_final: false, is_interface: false, protected_namespace: None, interfaces: Vec::new(), init_method: Index::new(0), traits: Vec::new() }],
        classes: vec![Class { init_method: Index::new(1), traits: Vec::new() }],
        scripts: vec![Script { init_method: Index::new(2), traits: vec![holder] }],
        method_bodies: vec![body(0, 2), body(1, 1), body(2, 0)],
    }
}
