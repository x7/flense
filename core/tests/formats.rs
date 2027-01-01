mod common;

use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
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
use swf::{Color, Compression, DefineBitsJpeg3, FillStyle, Fixed8, ShapeRecord, Tag};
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

#[test]
fn gradients_with_many_colors_keep_their_ends() {
    let hues = ["#00f", "#0ff", "#0f0", "#ff0"];
    for n in [15, 16, 17, 18, 31, 40] {
        let last = n - 1;
        let stops: String = (0..n).map(|i| format!("<stop offset='{}' stop-color='{}'/>", i as f32 / last as f32, if i == last { "#f00" } else { hues[i * 4 / last] })).collect();
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><linearGradient id='g'>{stops}</linearGradient><path fill='url(#g)' d='M0 0H8V8H0Z'/></svg>");
        let mut doc = movie(&[Tag::ShowFrame]);
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap();
        let shape = match doc.parse_char(id) {
            Some(Tag::DefineShape(s)) => s,
            _ => panic!(),
        };
        let kept = match &shape.styles.fill_styles[0] {
            FillStyle::LinearGradient(g) => &g.records,
            _ => panic!(),
        };
        assert!(kept.len() == n.min(15), "{n} colors became {}", kept.len());
        assert_eq!((kept[0].ratio, kept[0].color), (0, Color::from_rgb(0x0000ff, 255)), "{n}");
        assert_eq!((kept[14].ratio, kept[14].color), (255, Color::from_rgb(0xff0000, 255)), "{n}");

        let row = drawing(&doc, id);
        for (x, want) in [(2, [0, 0, 255, 255]), (12, [0, 255, 255, 255]), (20, [0, 255, 0, 255])] {
            let got = &row[4 * (32 * 16 + x)..][..4];
            assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 6), "{n} colors at {x}: {got:?}");
        }
    }
}

#[test]
fn outlines_and_fills_survive_svg_imports() {
    let body = "<path fill='#0f0' d='M0 0H8V8H0Z'/><path fill='#f00' stroke='#00f' stroke-width='1' d='M1 1H4V4H1Z'/><path fill='none' stroke='#fff' stroke-width='1' d='M5 1H7V4H5Z'/><path fill='#ff0' d='M1 5H7V7H1Z'/>";
    let mut doc = movie(&[Tag::ShowFrame]);
    let id = doc.add_bytes(format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'>{body}</svg>").as_bytes(), "svg", "").unwrap();
    let mut again = doc.clone();
    let text = svg::render(&Stage::new(Arc::new(doc.clone())), id, 0).unwrap();
    edit::replace_with(&mut again, id, text.as_bytes(), "svg").unwrap();

    let shot = drawing(&doc, id);
    for (x, y, want) in [(0, 10, [0, 255, 0, 255]), (4, 10, [0, 0, 255, 255]), (10, 10, [255, 0, 0, 255]), (20, 10, [255; 4]), (24, 10, [0, 255, 0, 255]), (16, 24, [255, 255, 0, 255])] {
        assert_eq!(shot[4 * (32 * y + x)..][..4], want, "{x}, {y}");
    }

    let count = |d: &Document| Stage::new(Arc::new(d.clone())).outlines(id, 0).len();
    assert_eq!((count(&doc), count(&again)), (5, 5));
}

#[test]
fn pictures_placed_in_an_svg_come_in() {
    let dots = image::RgbaImage::from_fn(4, 2, |x, y| image::Rgba([[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255]][(x / 2 + y * 2) as usize]));
    let mut png = Cursor::new(Vec::new());
    dots.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let link = format!("href='data:image/png;base64,{}' style='image-rendering:pixelated'", base64::engine::general_purpose::STANDARD.encode(png.into_inner()));
    let (red, green, blue, yellow, none) = ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255], [0; 4]);
    let half = [128, 0, 0, 128];

    let cases = [
        ("alone", format!("<image {link} x='2' y='2' width='4' height='4' preserveAspectRatio='none'/>"), 2, vec![(3, 3, red), (5, 3, green), (3, 5, blue), (5, 5, yellow), (1, 3, none), (7, 5, none)]),
        ("fitted", format!("<image {link} width='8' height='8'/>"), 2, vec![(1, 3, red), (7, 5, yellow), (1, 1, none), (7, 7, none)]),
        ("filling", format!("<image {link} x='2' y='2' width='4' height='4' preserveAspectRatio='xMidYMid slice'/>"), 2, vec![(3, 3, red), (5, 5, yellow), (1, 3, none), (7, 5, none)]),
        ("between", format!("<path fill='#00f' d='M0 0H8V8H0Z'/><image {link} width='4' height='2'/><path fill='#ff0' d='M2 0H4V1H2Z'/>"), 2, vec![(1, 0, red), (3, 0, yellow), (3, 1, yellow), (6, 6, blue)]),
        ("moved", format!("<g transform='translate(6 1) rotate(90)'><image {link} width='4' height='2'/></g>"), 2, vec![(5, 1, red), (5, 4, green), (4, 1, blue), (4, 4, yellow), (3, 1, none)]),
        ("twice", format!("<image {link} width='4' height='2'/><image {link} y='4' width='4' height='2'/>"), 2, vec![(0, 0, red), (0, 4, red), (0, 3, none)]),
        ("faded", format!("<image {link} width='4' height='2' opacity='.5'/><image {link} y='4' width='4' height='2'/>"), 3, vec![(0, 0, half), (0, 4, red)]),
        ("cut", format!("<clipPath id='c'><path d='M1 0H3V1H1Z'/></clipPath><image {link} width='4' height='2' clip-path='url(#c)'/>"), 2, vec![(1, 0, red), (2, 0, green), (0, 0, none), (1, 1, none), (3, 0, none)]),
        ("faded fill", format!("<pattern id='p' patternUnits='userSpaceOnUse' width='4' height='2'><image {link} width='4' height='2'/></pattern><path fill='url(#p)' fill-opacity='.5' d='M0 0H4V2H0Z'/>"), 2, vec![(0, 0, half)]),
        ("svg", "<image width='4' height='4' x='2' href=\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='2' height='2'%3E%3Cpath fill='red' d='M0 0H1V2H0Z'/%3E%3C/svg%3E\"/>".into(), 1, vec![(3, 1, red), (5, 1, none), (1, 1, none)]),
    ];
    for (name, body, chars, dots) in cases {
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'>{body}</svg>");
        let mut doc = movie(&[Tag::ShowFrame]);
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(doc.chars.len(), chars, "{name}");
        let shot = drawing(&doc, id);
        for (x, y, want) in dots {
            let got = &shot[4 * (32 * (y * 4 + 2) + x * 4 + 2)..][..4];
            assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 6), "{name} at {x}, {y}: {got:?}, not {want:?}");
        }
    }
}

#[test]
fn clipped_and_masked_parts_of_an_svg_stay_hidden() {
    let dots = image::RgbaImage::from_fn(4, 2, |x, y| image::Rgba([[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255]][(x / 2 + y * 2) as usize]));
    let mut png = Cursor::new(Vec::new());
    dots.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let link = format!("href='data:image/png;base64,{}' style='image-rendering:pixelated'", base64::engine::general_purpose::STANDARD.encode(png.into_inner()));
    let (red, blue, yellow, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255], [0; 4]);
    let half = [128, 0, 0, 128];
    let all = "<path fill='red' d='M0 0H8V8H0Z'/>";
    let left = "<clipPath id='c'><path d='M0 0H4V8H0Z'/></clipPath>";

    let cases = [
        ("clip", format!("{left}<g clip-path='url(#c)'>{all}</g>"), vec![(1, 1, red), (3, 7, red), (4, 1, none), (7, 7, none)]),
        ("outline", format!("{left}<path clip-path='url(#c)' fill='red' stroke='#00f' stroke-width='2' d='M2 2H6V6H2Z'/>"), vec![(1, 3, blue), (3, 1, blue), (3, 3, red), (4, 1, none), (6, 3, none), (0, 0, none)]),
        ("line", format!("{left}<path clip-path='url(#c)' stroke='#00f' stroke-width='2' d='M0 4H8'/>"), vec![(1, 3, blue), (3, 4, blue), (4, 4, none), (1, 1, none)]),
        ("two holes", format!("<clipPath id='c'><path d='M0 0H3V3H0Z'/><path d='M2 2H8V8H2Z'/></clipPath><g clip-path='url(#c)'>{all}</g>"), vec![(1, 1, red), (2, 2, red), (7, 7, red), (4, 1, none), (1, 4, none)]),
        ("ring", format!("<clipPath id='c'><path clip-rule='evenodd' d='M0 0H8V8H0ZM2 2H6V6H2Z'/></clipPath><g clip-path='url(#c)'>{all}</g>"), vec![(1, 1, red), (7, 4, red), (3, 3, none), (5, 5, none)]),
        ("nested", format!("{left}<clipPath id='d'><path d='M0 0H8V4H0Z'/></clipPath><g clip-path='url(#c)'><g clip-path='url(#d)'>{all}</g><path fill='#00f' d='M2 6H8V8H2Z'/></g>"), vec![(1, 1, red), (5, 1, none), (1, 5, none), (3, 7, blue), (5, 7, none)]),
        ("clipped clip", format!("{left}<clipPath id='d' clip-path='url(#c)'><path d='M0 0H8V4H0Z'/></clipPath><g clip-path='url(#d)'>{all}</g>"), vec![(1, 1, red), (5, 1, none), (1, 5, none)]),
        ("moved", format!("{left}<g transform='translate(8 0) rotate(90)' clip-path='url(#c)'>{all}</g>"), vec![(1, 1, red), (7, 3, red), (1, 4, none), (7, 7, none)]),
        ("own box", format!("<clipPath id='c' clipPathUnits='objectBoundingBox'><path d='M0 0H.5V1H0Z'/></clipPath><path clip-path='url(#c)' fill='red' d='M2 2H6V6H2Z'/>"), vec![(2, 3, red), (4, 3, none), (0, 3, none)]),
        ("picture", format!("<clipPath id='c'><path d='M2 0H8V8H2Z'/></clipPath><image {link} width='4' height='2' clip-path='url(#c)'/>"), vec![(1, 0, none), (2, 1, yellow), (5, 1, none)]),
        ("nothing left", format!("<clipPath id='c'><path d='M20 20H24V24Z'/></clipPath><g clip-path='url(#c)'>{all}</g><path fill='#00f' d='M0 0H2V2H0Z'/>"), vec![(1, 1, blue), (4, 4, none)]),
        ("mask", format!("<mask id='m'><path fill='#fff' d='M0 0H4V8H0Z'/></mask><g mask='url(#m)'>{all}</g>"), vec![(1, 1, red), (5, 1, none)]),
        ("mask with a hole", format!("<mask id='m'><path fill='#fff' d='M0 0H8V8H0Z'/><path d='M2 2H6V6H2Z'/></mask><g mask='url(#m)'>{all}</g>"), vec![(1, 1, red), (7, 7, red), (3, 3, none), (5, 5, none)]),
        ("alpha mask", format!("<mask id='m' style='mask-type:alpha'><path d='M0 0H4V8H0Z'/><path fill-opacity='.5' d='M4 0H6V8H4Z'/></mask><g mask='url(#m)'>{all}</g>"), vec![(1, 1, red), (5, 1, half), (7, 1, none)]),
        ("mask box", format!("<mask id='m' maskUnits='userSpaceOnUse' x='0' y='0' width='8' height='4'><path fill='#fff' d='M0 0H8V8H0Z'/></mask><g mask='url(#m)'>{all}</g>"), vec![(1, 1, red), (1, 5, none)]),
        ("fading mask", format!("<linearGradient id='g'><stop stop-color='#fff'/><stop offset='1'/></linearGradient><mask id='m'><path fill='url(#g)' d='M0 0H8V8H0Z'/></mask><g mask='url(#m)'>{all}</g>"), vec![(0, 1, [239, 0, 0, 239]), (4, 1, [112, 0, 0, 112]), (7, 1, [16, 0, 0, 16])]),
        ("whitened mask", format!("<filter id='w'><feColorMatrix type='matrix' values='0 0 0 0 1 0 0 0 0 1 0 0 0 0 1 0 0 0 1 0'/></filter><mask id='m'><g filter='url(#w)'><path fill='#00f' d='M0 0H4V8H0Z'/></g></mask><g mask='url(#m)'>{all}</g>"), vec![(1, 1, red), (5, 1, none)]),
        ("faded picture", format!("<mask id='m'><path fill='#fff' fill-opacity='.5' d='M0 0H8V8H0Z'/></mask><image {link} width='4' height='2' mask='url(#m)'/>"), vec![(0, 0, half), (5, 1, none)]),
    ];
    let mut wrong = Vec::new();
    for (name, body, dots) in cases {
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'>{body}</svg>");
        let mut doc = movie(&[Tag::ShowFrame]);
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(doc.chars.len(), 1 + name.ends_with("picture") as usize, "{name}");
        let shot = drawing(&doc, id);
        for (x, y, want) in dots {
            let got = &shot[4 * (32 * (y * 4 + 2) + x * 4 + 2)..][..4];
            if got.iter().zip(want).any(|(a, b)| a.abs_diff(b) > 5) {
                wrong.push(format!("{name} at {x}, {y}: {got:?}, not {want:?}"));
            }
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn clipped_curves_stay_curves() {
    let text = "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><clipPath id='c'><circle cx='3' cy='4' r='3'/></clipPath><circle cx='5' cy='4' r='3' fill='red' clip-path='url(#c)'/></svg>";
    let mut doc = movie(&[Tag::ShowFrame]);
    let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap();
    let shape = match doc.parse_char(id) {
        Some(Tag::DefineShape(s)) => s,
        _ => panic!(),
    };
    let curved = shape.shape.iter().filter(|r| matches!(r, ShapeRecord::CurvedEdge { .. })).count();
    assert!(curved > 1 && curved + 3 >= shape.shape.len() && shape.shape.len() < 24, "{curved} of {}", shape.shape.len());

    let (b, shot) = (&shape.edge_bounds, drawing(&doc, id));
    let near = |got: swf::Twips, want: f64| (got.to_pixels() - want).abs() < 0.11;
    assert!(near(b.x_min, 2.0) && near(b.x_max, 6.0) && near(b.y_min, 4.0 - 8f64.sqrt()) && near(b.y_max, 4.0 + 8f64.sqrt()), "{b:?}");
    let area = shot.chunks(4).map(|p| p[3] as f64 / 255.0 / 16.0).sum::<f64>();
    let want = 18.0 * (1f64 / 3.0).acos() - 2.0 * 8f64.sqrt();
    assert!((area - want).abs() < 0.5, "{area}, not {want}");
}

#[test]
fn open_outlines_stay_open_on_filled_svg_shapes() {
    let (red, blue, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [0; 4]);
    let ink = "fill='red' stroke='#00f' stroke-width='2'";
    let cases = [
        ("open", format!("<path {ink} d='M1 1H7V7H1'/>"), vec![(4, 0, blue), (7, 4, blue), (4, 7, blue), (0, 4, none), (1, 4, red)]),
        ("polyline", format!("<polyline {ink} points='1,1 7,1 7,7 1,7'/>"), vec![(4, 0, blue), (4, 7, blue), (0, 4, none), (1, 4, red)]),
        ("curve", format!("<path {ink} d='M1 1C9 1 9 7 1 7'/>"), vec![(6, 4, blue), (0, 4, none), (1, 4, red)]),
        ("closed", format!("<path {ink} d='M1 1H7V7H1Z'/>"), vec![(4, 0, blue), (7, 4, blue), (0, 4, blue), (3, 3, red)]),
        ("open then closed", format!("<path {ink} stroke-width='1' d='M.5 .5H7.5V3.5H.5M.5 4.5H7.5V7.5H.5Z'/>"), vec![(4, 0, blue), (0, 1, red), (0, 2, red), (4, 4, blue), (0, 6, blue), (4, 6, red)]),
        ("closed then open", format!("<path {ink} stroke-width='1' d='M.5 .5H7.5V3.5H.5ZM.5 4.5H7.5V7.5H.5'/>"), vec![(0, 2, blue), (4, 4, blue), (7, 6, blue), (0, 5, red), (0, 6, red)]),
        ("next shape", format!("<path {ink} d='M1 1H4V7H1'/><path {ink} stroke-width='1' d='M6 2H7.5V6H6Z'/>"), vec![(0, 4, none), (1, 4, red), (3, 4, blue), (7, 4, blue), (5, 4, blue)]),
        ("line only", "<path fill='none' stroke='#00f' stroke-width='2' d='M1 1H7V7H1'/>".into(), vec![(4, 0, blue), (0, 4, none), (3, 4, none)]),
    ];
    let mut wrong = Vec::new();
    for (name, body, dots) in cases {
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'>{}</svg>", body.replace("stroke-width='2' stroke-width='1'", "stroke-width='1'"));
        let mut doc = movie(&[Tag::ShowFrame]);
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap();
        let mut again = doc.clone();
        let back = svg::render(&Stage::new(Arc::new(doc.clone())), id, 0).unwrap();
        edit::replace_with(&mut again, id, back.as_bytes(), "svg").unwrap();
        for (when, doc) in [("imported", &doc), ("exported and imported", &again)] {
            let shot = drawing(doc, id);
            for &(x, y, want) in &dots {
                let got = &shot[4 * (32 * (y * 4 + 2) + x * 4 + 2)..][..4];
                if got.iter().zip(want).any(|(a, b)| a.abs_diff(b) > 5) {
                    wrong.push(format!("{name}, {when}, at {x}, {y}: {got:?}, not {want:?}"));
                }
            }
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn overlapping_fills_are_solid_unless_the_shape_wants_holes() {
    let (red, none) = ([255, 0, 0, 255], [0; 4]);
    let star = "d='M4 .2L6.3 7.4L.2 3H7.8L1.7 7.4Z'";
    let cases = [
        ("star", star.to_string(), vec![(3, 4, red), (4, 4, red), (3, 2, red), (0, 0, none), (4, 7, none)]),
        ("star with a hole", format!("fill-rule='evenodd' {star}"), vec![(3, 4, none), (4, 4, none), (3, 2, red), (0, 0, none)]),
        ("two squares", "d='M0 0H5V5H0ZM3 3H8V8H3Z'".into(), vec![(1, 1, red), (3, 3, red), (4, 4, red), (6, 6, red), (6, 1, none)]),
        ("ring", "d='M0 0H8V8H0ZM2 2V6H6V2Z'".into(), vec![(1, 1, red), (7, 4, red), (3, 3, none), (5, 5, none)]),
        ("even-odd ring", "fill-rule='evenodd' d='M0 0H8V8H0ZM2 2H6V6H2Z'".into(), vec![(1, 1, red), (7, 4, red), (3, 3, none), (5, 5, none)]),
    ];
    let mut wrong = Vec::new();
    for (name, path, dots) in cases {
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><path fill='red' {path}/></svg>");
        let mut doc = movie(&[Tag::ShowFrame]);
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap();
        let saved = Document::from_bytes(&doc.path, &doc.to_bytes(Compression::None).unwrap()).unwrap();
        let mut again = doc.clone();
        let back = svg::render(&Stage::new(Arc::new(doc.clone())), id, 0).unwrap();
        edit::replace_with(&mut again, id, back.as_bytes(), "svg").unwrap();
        for (when, doc) in [("imported", &doc), ("saved", &saved), ("exported and imported", &again)] {
            let shot = drawing(doc, id);
            for &(x, y, want) in &dots {
                let got = &shot[4 * (32 * (y * 4 + 2) + x * 4 + 2)..][..4];
                if got != want {
                    wrong.push(format!("{name}, {when}, at {x}, {y}: {got:?}, not {want:?}"));
                }
            }
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn solid_and_holed_fills_can_share_an_svg() {
    let (red, blue, black, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 0, 255], [0; 4]);
    let star = "d='M4 .2L6.3 7.4L.2 3H7.8L1.7 7.4Z'";
    let ring = "<path fill='blue' fill-rule='evenodd' d='M0 0H2V2H0ZM.5 .5H1.5V1.5H.5Z'/>";
    let solid = vec![(16, 17, red), (16, 9, red), (0, 28, none)];
    let cases = [
        ("star and ring", 10, format!("<path fill='red' {star}/>{ring}"), [solid.clone(), vec![(1, 1, blue), (4, 4, none)]].concat()),
        ("ring and star", 10, format!("{ring}<path fill='red' {star}/>"), [solid.clone(), vec![(1, 1, blue), (4, 4, none)]].concat()),
        ("outlined star and ring", 10, format!("<path fill='red' stroke='black' stroke-width='.5' {star}/>{ring}"), vec![(16, 15, red), (16, 12, black), (16, 9, red), (1, 1, blue), (4, 4, none)]),
        ("star in an old movie", 9, format!("<path fill='red' {star}/>"), solid),
    ];
    let mut wrong = Vec::new();
    for (name, version, body, dots) in cases {
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'>{body}</svg>");
        let mut data = movie(&[Tag::ShowFrame]).to_bytes(Compression::None).unwrap();
        data[3] = version;
        let mut doc = Document::from_bytes(Path::new("test.swf"), &data).unwrap();
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap();
        let mut again = doc.clone();
        let back = svg::render(&Stage::new(Arc::new(doc.clone())), id, 0).unwrap();
        edit::replace_with(&mut again, id, back.as_bytes(), "svg").unwrap();
        for (when, doc) in [("imported", &doc), ("exported and imported", &again)] {
            let shot = drawing(doc, id);
            for &(x, y, want) in &dots {
                let got = &shot[4 * (32 * y + x)..][..4];
                if got != want {
                    wrong.push(format!("{name}, {when}, at {x}, {y}: {got:?}, not {want:?}"));
                }
            }
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn dashed_lines_keep_their_gaps() {
    let (red, blue, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [0; 4]);
    let gaps = vec![(4, 16, red), (12, 16, none), (20, 16, red), (28, 16, none)];
    let cases = [
        ("dashes", "<path stroke='red' stroke-width='2' stroke-dasharray='2' d='M0 4H8'/>", gaps.clone()),
        ("offset dashes", "<path stroke='red' stroke-width='2' stroke-dasharray='2' stroke-dashoffset='2' d='M0 4H8'/>", vec![(4, 16, none), (12, 16, red), (20, 16, none), (28, 16, red)]),
        ("stretched dashes", "<path transform='scale(4 1)' stroke='red' stroke-width='2' stroke-dasharray='.5' d='M0 4H2'/>", gaps),
        ("curved dashes", "<circle cx='4' cy='4' r='3' fill='none' stroke='red' stroke-dasharray='4.712'/>", vec![(24, 24, red), (7, 24, none), (7, 7, red), (24, 7, none)]),
        ("round dots", "<path stroke='red' stroke-width='2' stroke-linecap='round' stroke-dasharray='0 4' d='M2 4H7'/>", vec![(8, 16, red), (16, 16, none), (24, 16, red)]),
        ("dot on the end", "<path stroke='red' stroke-width='2' stroke-linecap='round' stroke-dasharray='0 4' d='M2 4H6.004'/>", vec![(8, 16, red), (16, 16, none), (24, 16, red)]),
        ("square dots on a slope", "<path stroke='red' stroke-width='4' stroke-linecap='square' stroke-dasharray='0 20' d='M4 4L6 7.464'/>", vec![(16, 16, red), (25, 18, red), (6, 13, red), (23, 23, none), (8, 8, none)]),
        ("dashes around a fill", "<path fill='blue' stroke='red' stroke-width='2' stroke-dasharray='3' d='M1 1H7V7H1Z'/>", vec![(16, 16, blue), (8, 4, red), (22, 2, none), (22, 6, blue)]),
        ("no gaps", "<path stroke='red' stroke-width='2' stroke-dasharray='2 0' d='M0 4H8'/>", vec![(4, 16, red), (8, 16, red), (12, 16, red), (28, 16, red)]),
        ("all gap", "<path fill='blue' stroke='red' stroke-width='2' stroke-dasharray='99' stroke-dashoffset='99' d='M1 1H7V7H1Z'/>", vec![(16, 16, blue), (16, 2, none)]),
        ("masked dashes", "<mask id='m' maskUnits='userSpaceOnUse' x='0' y='0' width='8' height='8'><rect width='8' height='4' fill='white'/></mask><path mask='url(#m)' stroke='red' stroke-width='2' stroke-dasharray='2' d='M0 4H8'/>", vec![(4, 14, red), (4, 18, none), (12, 14, none), (20, 14, red)]),
    ];
    let mut wrong = Vec::new();
    for (name, body, dots) in cases {
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'>{body}</svg>");
        let mut doc = movie(&[Tag::ShowFrame]);
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap();
        let shot = drawing(&doc, id);
        for (x, y, want) in dots {
            let got = &shot[4 * (32 * y + x)..][..4];
            if got != want {
                wrong.push(format!("{name} at {x}, {y}: {got:?}, not {want:?}"));
            }
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn tiny_lines_with_caps_draw_dots() {
    let (red, blue, none) = ([255, 0, 0, 255], [0, 0, 255, 255], [0; 4]);
    let cases = [
        ("icon dot", "<line x1='4' y1='6' x2='4.01' y2='6' stroke='red' stroke-width='2' stroke-linecap='round'/>", vec![(16, 24, red), (14, 24, red), (18, 24, red), (22, 24, none), (16, 18, none)]),
        ("bar and dot", "<path stroke='red' stroke-width='2' stroke-linecap='round' d='M4 1V3M4 6h.01'/>", vec![(16, 8, red), (16, 18, none), (16, 24, red)]),
        ("three dots", "<path stroke='red' stroke-width='1.5' stroke-linecap='round' d='M1 4h.01M4 4v.01M7 4h-.01'/>", vec![(4, 16, red), (10, 16, none), (16, 16, red), (22, 16, none), (28, 16, red)]),
        ("no length at all", "<path stroke='red' stroke-width='2' stroke-linecap='round' d='M2 4h0M6 4z'/>", vec![(8, 16, red), (16, 16, none), (24, 16, red)]),
        ("square dot", "<path stroke='red' stroke-width='2' stroke-linecap='square' d='M4 4h.01'/>", vec![(16, 16, red), (13, 13, red), (18, 18, red), (22, 16, none)]),
        ("square dot on a slope", "<path stroke='red' stroke-width='4' stroke-linecap='square' d='M4 4l.01 .01'/>", vec![(16, 16, red), (16, 7, red), (24, 16, red), (23, 23, none), (9, 9, none)]),
        ("flat ends", "<path stroke='red' stroke-width='2' d='M1 1h2M4 4h.01'/>", vec![(8, 4, red), (16, 14, none), (16, 18, none)]),
        ("dot by a fill", "<path fill='blue' stroke='red' stroke-width='2' stroke-linecap='round' d='M1 1H4V4H1ZM6 6h.01'/>", vec![(10, 10, blue), (10, 4, red), (24, 24, red), (20, 14, none)]),
        ("masked dot", "<mask id='m' maskUnits='userSpaceOnUse' x='0' y='0' width='8' height='8'><rect width='8' height='4' fill='white'/></mask><path mask='url(#m)' stroke='red' stroke-width='4' stroke-linecap='round' d='M4 4h.01'/>", vec![(16, 12, red), (16, 20, none)]),
    ];
    let mut wrong = Vec::new();
    for (name, body, dots) in cases {
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'>{body}</svg>");
        let mut doc = movie(&[Tag::ShowFrame]);
        let id = doc.add_bytes(text.as_bytes(), "svg", "").unwrap();
        let shot = drawing(&doc, id);
        for (x, y, want) in dots {
            let got = &shot[4 * (32 * y + x)..][..4];
            if got != want {
                wrong.push(format!("{name} at {x}, {y}: {got:?}, not {want:?}"));
            }
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
