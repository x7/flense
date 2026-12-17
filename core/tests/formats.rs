mod common;

use std::io::{Cursor, Write};
use std::path::Path;

use common::movie;
use flash_lso::types::{AMFVersion, Element, Lso, Value};
use flense_core::cookie::{self, Cookie};
use flense_core::document::Document;
use flense_core::{memory, program, scan};
use swf::{Compression, Tag};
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
