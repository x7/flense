mod common;

use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::Arc;

use common::movie;
use flash_lso::types::{AMFVersion, Element, Lso, Value};
use flense_core::cookie::{self, Cookie};
use flense_core::document::Document;
use flense_core::export::batch::{self, Format, Plan, Progress, What};
use flense_core::export::sound::Pcm;
use flense_core::export::svg;
use flense_core::geom::Bounds;
use flense_core::render::Stage;
use flense_core::script::index::Scripts;
use flense_core::uses::Uses;
use flense_core::{edit, import, memory, program, scan};
use swf::{Compression, DefineBitsJpeg3, Fixed8, Tag};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const LIST: &str = "<swc><libraries><library path=\"library.swf\"><digests><digest type=\"SHA-256\" signed=\"false\" value=\"00\"/></digests></library></libraries></swc>";

#[test]
fn swc_files_open_and_save() {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let small = movie(&[Tag::ShowFrame]).to_bytes(Compression::Zlib).unwrap();
    for (name, data) in [("catalog.xml", LIST.as_bytes()), ("library.swf", &small), ("icon.png", b"hi")] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }

    let data = zip.finish().unwrap().into_inner();
    let mut doc = Document::from_bytes(Path::new("a.swc"), &data).unwrap();
    doc.add_sprite().unwrap();
    let dir = std::env::temp_dir().join(format!("flense-swc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.swc");
    doc.save(&path, Compression::Zlib).unwrap();
    let next = Document::open(&path).unwrap();
    assert_eq!(next.chars.len(), 1);
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let list = std::io::read_to_string(zip.by_name("catalog.xml").unwrap()).unwrap();
    assert!(!list.contains("value=\"00\"") && list.len() == LIST.len() + 62, "{list}");
    assert_eq!(std::io::read_to_string(zip.by_name("icon.png").unwrap()).unwrap(), "hi");
    doc.save(&dir.join("a.swf"), Compression::Zlib).unwrap();
    assert!(std::fs::read(dir.join("a.swf")).unwrap().starts_with(b"CWS"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn programs_hold_one_movie() {
    let movie = movie(&[Tag::ShowFrame]).to_bytes(Compression::Zlib).unwrap();
    let base = [b"MZ".as_slice(), &[7; 100]].concat();
    let once = program::join(&base, &movie).unwrap();
    assert_eq!(program::join(&once, &movie).unwrap(), once);
    assert_eq!(scan::carve(&once), [(102, movie.len())]);
    assert!(program::join(b"hello", &movie).is_err());
}

#[test]
fn original_images_open_and_keep_their_alpha() {
    let pic = image::RgbaImage::from_fn(8, 8, |x, _| image::Rgba([255, 255, 255, if x < 4 { 255 } else { 128 }]));
    let (mut png, mut jpeg) = (Cursor::new(Vec::new()), Cursor::new(Vec::new()));
    pic.write_to(&mut png, image::ImageFormat::Png).unwrap();
    image::DynamicImage::ImageRgba8(pic.clone()).into_rgb8().write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
    let mut alpha = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    alpha.write_all(&pic.pixels().map(|p| p[3]).collect::<Vec<_>>()).unwrap();
    let alpha = alpha.finish().unwrap();
    let clear = Tag::DefineBitsJpeg3(DefineBitsJpeg3 { id: 2, version: 3, deblocking: Fixed8::ZERO, data: jpeg.get_ref(), alpha_data: &alpha });
    let mut doc = movie(&[Tag::ShowFrame]);
    doc.insert_tag(None, 0, import::image(1, png.get_ref(), 10).unwrap());
    doc.insert_tag(None, 1, edit::encode(&clear, 10).unwrap());
    doc.insert_tag(None, 2, import::image(3, jpeg.get_ref(), 10).unwrap());

    let out = std::env::temp_dir().join(format!("flense-images-{}", std::process::id()));
    let scripts = Scripts::of(&doc);
    let progress = Progress::default();
    batch::run(&Stage::new(Arc::new(doc)), &scripts, &Plan { items: vec![(What::Images, Format::Original)], only: None, scripts: None, zoom: 1.0, out: out.clone() }, &progress);
    assert!(progress.problems.lock().is_empty());
    let read = |name: &str| std::fs::read(out.join("images").join(name)).unwrap();
    for name in ["image_1.png", "image_2.png"] {
        let back = image::load_from_memory_with_format(&read(name), image::ImageFormat::Png).unwrap().into_rgba8();
        assert!(back.pixels().map(|p| p[3]).eq(pic.pixels().map(|p| p[3])), "{name}");
    }

    assert_eq!(&read("image_3.jpg"), jpeg.get_ref());
    std::fs::remove_dir_all(out).unwrap();
}

fn export(doc: &Document, out: &Path, items: Vec<(What, Format)>) {
    let progress = Progress::default();
    let plan = Plan { items, only: None, scripts: None, zoom: 2.0, out: out.to_path_buf() };
    batch::run(&Stage::new(Arc::new(doc.clone())), &Scripts::of(doc), &plan, &progress);
    assert!(progress.problems.lock().is_empty(), "{:?}", progress.problems.lock());
}

fn checks() -> Vec<u8> {
    let mut png = Cursor::new(Vec::new());
    let pic = image::RgbaImage::from_fn(8, 8, |x, y| image::Rgba([x as u8 * 30, y as u8 * 30, 200, if x < 4 { 255 } else { 128 }]));
    pic.write_to(&mut png, image::ImageFormat::Png).unwrap();

    png.into_inner()
}

fn drawing(doc: &Document, id: u16) -> Vec<u8> {
    let stage = Stage::new(Arc::new(doc.clone()));

    stage.render_char(id, 0, Bounds { x0: 0.0, y0: 0.0, x1: 8.0, y1: 8.0 }, 4.0).unwrap().data().to_vec()
}

#[test]
fn folders_only_bring_back_what_changed() {
    let mut start = movie(&[Tag::ShowFrame]);
    start.add_bytes(&checks(), "png", "").unwrap();
    start.add_bytes(b"one", "bin", "").unwrap();
    let shape = start.add_bytes(b"<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><circle cx='4' cy='4' r='3' fill='red'/></svg>", "svg", "").unwrap();
    let field = start.add_field("").unwrap();
    let styled = match start.parse_char(field) {
        Some(Tag::DefineEditText(t)) => edit::encode(&Tag::DefineEditText(Box::new(t.with_is_html(true).with_initial_text(Some("<b>bold</b> text".into())))), 10).unwrap(),
        _ => panic!(),
    };
    start.swap_char(field, styled).unwrap();
    start.add_bytes(&Pcm { rate: 22050, channels: 1, samples: vec![500; 64] }.wav(), "wav", "").unwrap();

    for (i, shapes) in [Format::Svg, Format::Png].into_iter().enumerate() {
        let out = std::env::temp_dir().join(format!("flense-folder-{i}-{}", std::process::id()));
        export(&start, &out, vec![(What::Images, Format::Original), (What::Shapes, shapes), (What::Texts, Format::Plain), (What::Sounds, Format::Original), (What::Binary, Format::Bin)]);
        std::fs::write(out.join("binary/binary_3.bin"), b"two").unwrap();
        let mut doc = start.clone();
        let done = edit::import_folder(&mut doc, &Scripts::of(&start), &out).unwrap();
        assert!(done.problems.is_empty());
        assert_eq!((done.done, doc.tags.len(), shape), (1, start.tags.len(), 4));
        let changed: Vec<_> = doc.tags.iter().zip(&start.tags).filter(|(a, b)| a.full() != b.full()).map(|(a, _)| a.lead_id()).collect();
        assert_eq!(changed, [Some(3)]);
        std::fs::remove_dir_all(out).unwrap();
    }
}

#[test]
fn pictures_in_shapes_survive_svg_edits() {
    let mut doc = movie(&[Tag::ShowFrame]);
    let shape = doc.add_bytes(&checks(), "png", "").unwrap();
    let text = svg::render(&Stage::new(Arc::new(doc.clone())), shape, 0).unwrap();
    let before = drawing(&doc, shape);
    let near = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) < 6);

    let mut same = doc.clone();
    edit::replace_with(&mut same, shape, text.as_bytes(), "svg").unwrap();
    assert_eq!(same.chars.len(), 2);
    assert!(Uses::of(&same).needs_of(shape).eq(&[1]) && near(&drawing(&same, shape), &before));

    let mut fresh = movie(&[Tag::ShowFrame]);
    let id = fresh.add_bytes(text.as_bytes(), "svg", "").unwrap();
    assert_eq!(fresh.chars.len(), 2);
    assert!(near(&drawing(&fresh, id), &before));

    let out = std::env::temp_dir().join(format!("flense-both-{}", std::process::id()));
    export(&doc, &out, vec![(What::Images, Format::Original), (What::Shapes, Format::Svg)]);
    std::fs::write(out.join("shapes/shape_2.svg"), text.replace("</svg>", "<path fill='#ff0000' d='M0 0L2 0L2 2Z'/></svg>")).unwrap();
    let mut other = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 255, 0, 255])).write_to(&mut other, image::ImageFormat::Png).unwrap();
    std::fs::write(out.join("images/image_1.png"), other.into_inner()).unwrap();
    let scripts = Scripts::of(&doc);
    let done = edit::import_folder(&mut doc, &scripts, &out).unwrap();
    assert_eq!((done.done, doc.chars.len()), (2, 2));
    assert_eq!(drawing(&doc, shape)[4 * (32 * 20 + 20)..][..4], [0, 255, 0, 255]);
    std::fs::remove_dir_all(out).unwrap();
}

fn element(name: &str, value: Value) -> Element {
    Element::new(name, value)
}

fn round_trip(version: AMFVersion) {
    let mut c = Cookie { path: "a.sol".into(), lso: Lso::new_empty("a", version) };
    let mut score = cookie::blank("Number", version);
    cookie::put(&mut score, "12.5").unwrap();
    assert!(cookie::put(&mut score, "lots").is_err());
    let mut held = cookie::blank("Object", version);
    cookie::fields(&mut held).unwrap().push(element("score", score));
    let mut other = cookie::blank("Object", version);
    cookie::fields(&mut other).unwrap().push(element("name", cookie::blank("Text", version)));
    c.lso.body = vec![element("player", held), element("other", other)];
    let mut next = Cookie::read(Path::new("a.sol"), &c.to_bytes().unwrap()).unwrap();
    let found = cookie::fields(&mut next.lso.body[0].value).unwrap();
    assert_eq!((found[0].name.as_str(), cookie::text(&found[0].value).unwrap().as_str()), ("score", "12.5"));
    assert_eq!(cookie::fields(&mut next.lso.body[1].value).unwrap()[0].name, "name");
}

#[test]
fn save_files_change() {
    round_trip(AMFVersion::AMF0);
    round_trip(AMFVersion::AMF3);
}

#[cfg(target_os = "linux")]
#[test]
fn movies_are_found_in_memory() {
    let id = std::process::id();
    let data = movie(&[Tag::SetBackgroundColor(swf::Color::from_rgb(0x123456, 255)), Tag::ShowFrame]).to_bytes(Compression::Zlib).unwrap();
    let list = memory::search(id).unwrap();
    assert!(list.iter().any(|f| f.data == data));
}
