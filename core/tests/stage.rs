mod common;

use std::sync::Arc;

use common::movie;
use flense_core::document::{Document, Kind};
use flense_core::geom::Mat;
use flense_core::place::{Change, Spot};
use flense_core::render::Stage;
use flense_core::timeline::Placed;
use swf::Tag;

const SQUARE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#ff0000"/></svg>"##;

fn frames() -> Document {
    movie(&[Tag::ShowFrame, Tag::ShowFrame, Tag::ShowFrame])
}

fn at(doc: &Document, frame: usize, depth: u16) -> Option<Arc<Placed>> {
    Stage::new(Arc::new(doc.clone())).timeline(None).frames[frame].placed.iter().find(|p| p.depth == depth).cloned()
}

fn reread(doc: &Document) -> Document {
    Document::from_bytes(&doc.path, &doc.to_bytes(swf::Compression::None).unwrap()).unwrap()
}

#[test]
fn shapes_can_be_added_moved_and_removed() {
    let mut doc = frames();
    let id = doc.add_bytes(SQUARE.as_bytes(), "svg", "square").unwrap();
    let spot = doc.add_placed(None, 1, id, &Mat::shift(30.0, 40.0)).unwrap();
    assert!(at(&doc, 0, spot.depth).is_none());
    assert_eq!(at(&doc, 2, spot.depth).unwrap().matrix.tx, 30.0);

    let later = Spot { frame: 2, ..spot };
    doc.move_placed(&later, &Mat::shift(5.0, -10.0)).unwrap();
    let now = at(&doc, 1, spot.depth).unwrap();
    assert_eq!((now.matrix.tx, now.matrix.ty), (35.0, 30.0));

    let want = Mat { a: 2.0, tx: 10.0, ..Mat::IDENTITY };
    doc.change_placed(&later, &now.matrix, &Change { name: Some("box".into()), matrix: Some(want), alpha: Some(0.5) }).unwrap();
    let doc2 = reread(&doc);
    let now = at(&doc2, 2, spot.depth).unwrap();
    assert_eq!((now.matrix, now.name.as_deref(), now.tint.mul[3]), (want, Some("box"), 0.5));
    let pix = Stage::new(Arc::new(doc2)).render_root(2, 1.0, false).unwrap();
    assert!(pix.pixel(45, 5).unwrap().red() > 100 && pix.pixel(55, 5).unwrap().alpha() == 0);

    doc.remove_placed(&later).unwrap();
    assert!((0..3).all(|f| at(&doc, f, spot.depth).is_none()));
}

#[test]
fn late_items_move_before_the_sprite_that_uses_them() {
    let mut doc = frames();
    let sprite = doc.add_sprite().unwrap();
    let shape = doc.add_bytes(SQUARE.as_bytes(), "svg", "").unwrap();
    doc.add_placed(Some(sprite), 0, shape, &Mat::IDENTITY).unwrap();
    assert!(doc.chars[&shape].tag < doc.chars[&sprite].tag);
    assert!(doc.add_placed(Some(sprite), 0, sprite, &Mat::IDENTITY).is_err());

    let a = doc.add_placed(None, 0, sprite, &Mat::IDENTITY).unwrap();
    let b = doc.add_placed(None, 0, shape, &Mat::IDENTITY).unwrap();
    doc.swap_depths(None, a.depth, b.depth).unwrap();
    assert_eq!(at(&doc, 0, b.depth).unwrap().id, sprite);
}

#[test]
fn pictures_fields_copies_and_frames() {
    let mut doc = frames();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(6, 4, image::Rgba([0, 0, 255, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let shape = doc.add_bytes(&png, "png", "pic").unwrap();
    assert_eq!(doc.chars[&shape].kind, Kind::Shape);
    let field = doc.add_field("Hello").unwrap();
    let twin = doc.copy_char(shape).unwrap();
    doc.insert_frame(None, 0).unwrap();
    let doc = reread(&doc);
    assert_eq!((doc.header.num_frames, doc.chars[&field].kind, doc.chars[&twin].kind), (4, Kind::EditText, Kind::Shape));
    let b = Stage::new(Arc::new(doc)).full_bounds(twin);
    assert_eq!((b.width(), b.height()), (6.0, 4.0));
}

#[test]
fn nine_slices_keep_their_corners() {
    let mut doc = frames();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect x="1" y="1" width="38" height="38" rx="12" fill="#fff" stroke="#000" stroke-width="2"/></svg>"##;
    let shape = doc.add_bytes(svg.as_bytes(), "svg", "box").unwrap();
    let sprite = doc.add_sprite().unwrap();
    doc.add_placed(Some(sprite), 0, shape, &Mat::IDENTITY).unwrap();
    doc.add_placed(None, 0, sprite, &Mat::scale(2.4, 2.0)).unwrap();
    let grid = swf::Tag::DefineScalingGrid { id: sprite, splitter_rect: swf::Rectangle { x_min: swf::Twips::from_pixels(14.0), x_max: swf::Twips::from_pixels(26.0), y_min: swf::Twips::from_pixels(14.0), y_max: swf::Twips::from_pixels(26.0) } };
    let plain = Stage::new(Arc::new(doc.clone())).render_root(0, 1.0, true).unwrap();
    let at = doc.tags.iter().position(|t| t.lead_id() == Some(sprite)).unwrap();
    doc.tags.insert(at + 1, flense_core::edit::encode(&grid, 10).unwrap());
    let sliced = Stage::new(Arc::new(doc)).render_root(0, 1.0, true).unwrap();
    let dark = |p: &flense_core::Pixmap, x: u32, y: u32| p.pixel(x, y).unwrap().red() < 100;
    assert!((1..60).all(|y| dark(&sliced, 48, 1) && !dark(&sliced, 48, 3 + y)));
    assert!(dark(&plain, 3, 40) && !dark(&sliced, 3, 40));
    if let Ok(dir) = std::env::var("FLENSE_SHOTS") {
        sliced.save_png(format!("{dir}/sliced.png")).unwrap();
        plain.save_png(format!("{dir}/plain.png")).unwrap();
    }
}
