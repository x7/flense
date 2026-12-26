use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use rayon::prelude::*;
use swf::{Tag, TagCode};

use super::{sheet, sound, svg, ttf, video, xfl, xml};
use crate::bitmap::{self, Source};
use crate::document::{Document, Kind};
use crate::font::{self, Fonts};
use crate::import;
use crate::render::Stage;
use crate::script::index::{Scripts, char_label};

pub const ZOOMS: [f64; 6] = [0.5, 1.0, 2.0, 3.0, 4.0, 8.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum What {
    Scripts,
    Images,
    Shapes,
    Morphs,
    Sprites,
    Frames,
    Buttons,
    Texts,
    Fonts,
    Sounds,
    Videos,
    Binary,
    Fla,
    Xfl,
    Xml,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Original,
    Png,
    Svg,
    Gif,
    Sheet,
    Wav,
    Source,
    Pcode,
    Plain,
    Html,
    Ttf,
    Flv,
    Bin,
    Fla,
    Xml,
}

impl What {
    pub const ALL: [What; 15] = [
        What::Scripts, What::Images, What::Shapes, What::Morphs, What::Sprites, What::Frames, What::Buttons, What::Texts, What::Fonts, What::Sounds, What::Videos, What::Binary, What::Fla, What::Xfl, What::Xml,
    ];

    pub fn label(self) -> &'static str {
        match self {
            What::Scripts => "Scripts",
            What::Images => "Images",
            What::Shapes => "Shapes",
            What::Morphs => "Morph shapes",
            What::Sprites => "Sprites",
            What::Frames => "Main timeline",
            What::Buttons => "Buttons",
            What::Texts => "Texts",
            What::Fonts => "Fonts",
            What::Sounds => "Sounds",
            What::Videos => "Videos",
            What::Binary => "Binary data",
            What::Fla => "FLA project",
            What::Xfl => "XFL folder",
            What::Xml => "SWF as XML",
        }
    }

    pub fn formats(self) -> &'static [Format] {
        match self {
            What::Scripts => &[Format::Source, Format::Pcode],
            What::Images => &[Format::Original, Format::Png],
            What::Shapes => &[Format::Svg, Format::Png],
            What::Morphs => &[Format::Svg, Format::Png, Format::Gif],
            What::Sprites => &[Format::Png, Format::Svg, Format::Gif, Format::Sheet],
            What::Frames => &[Format::Png, Format::Svg, Format::Gif],
            What::Buttons => &[Format::Png, Format::Svg],
            What::Texts => &[Format::Plain, Format::Html, Format::Svg],
            What::Fonts => &[Format::Ttf],
            What::Sounds => &[Format::Original, Format::Wav],
            What::Videos => &[Format::Flv],
            What::Binary => &[Format::Bin],
            What::Fla | What::Xfl => &[Format::Fla],
            What::Xml => &[Format::Xml],
        }
    }

    pub fn of(kind: Kind) -> What {
        match kind {
            Kind::Shape => What::Shapes,
            Kind::Morph => What::Morphs,
            Kind::Sprite => What::Sprites,
            Kind::Button => What::Buttons,
            Kind::Image => What::Images,
            Kind::Font => What::Fonts,
            Kind::Text | Kind::EditText => What::Texts,
            Kind::Sound => What::Sounds,
            Kind::Video => What::Videos,
            Kind::Binary => What::Binary,
        }
    }

    fn holds(self, kind: Kind) -> bool {
        What::of(kind) == self
    }

    fn folder(self) -> &'static str {
        match self {
            What::Scripts => "scripts",
            What::Images => "images",
            What::Shapes => "shapes",
            What::Morphs => "morphs",
            What::Sprites => "sprites",
            What::Frames => "frames",
            What::Buttons => "buttons",
            What::Texts => "texts",
            What::Fonts => "fonts",
            What::Sounds => "sounds",
            What::Videos => "videos",
            What::Binary => "binary",
            What::Fla | What::Xfl | What::Xml => "",
        }
    }
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Original => "Original",
            Format::Png => "PNG",
            Format::Svg => "SVG",
            Format::Gif => "GIF",
            Format::Sheet => "Sprite sheet + JSON",
            Format::Wav => "WAV",
            Format::Source => "ActionScript",
            Format::Pcode => "P-code",
            Format::Plain => "Plain text",
            Format::Html => "HTML text",
            Format::Ttf => "TTF",
            Format::Flv => "FLV",
            Format::Bin => "Raw bytes",
            Format::Fla => "CS5 and later",
            Format::Xml => "XML",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub items: Vec<(What, Format)>,
    pub only: Option<Vec<u16>>,
    pub scripts: Option<Vec<usize>>,
    pub zoom: f64,
    pub out: PathBuf,
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub stop: AtomicBool,
    pub problems: Mutex<Vec<String>>,
    pub written: AtomicUsize,
}

enum Job {
    Script(Format, usize),
    Char(Format, u16),
    Stream(Format, Option<u16>),
    Frame(Format, usize),
    Whole(What),
}

struct Run<'a> {
    stage: &'a Stage,
    scripts: &'a Scripts,
    plan: &'a Plan,
    progress: &'a Progress,
}

pub fn sound_count(doc: &Document) -> usize {
    let streams = |kind: Option<TagCode>| matches!(kind, Some(TagCode::SoundStreamBlock));
    let sprites = doc.chars.values().filter(|c| c.kind == Kind::Sprite && doc.tags[c.tag].kids().iter().any(|t| streams(t.kind()))).count();
    let root = doc.tags.iter().any(|t| streams(t.kind())) as usize;

    doc.chars.values().filter(|c| c.kind == Kind::Sound).count() + sprites + root
}

fn gif(frames: Vec<tiny_skia::Pixmap>, fps: f64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = image::codecs::gif::GifEncoder::new_with_speed(&mut out, 10);
    enc.set_repeat(image::codecs::gif::Repeat::Infinite)?;
    for f in frames {
        let rgba: Vec<u8> = f.pixels().iter().flat_map(|p| {
            let c = p.demultiply();

            match c.alpha() {
                0..=127 => [0; 4],
                _ => [c.red(), c.green(), c.blue(), 255],
            }
        }).collect();
        let pic = image::RgbaImage::from_raw(f.width(), f.height(), rgba).ok_or_else(|| anyhow!("bad frame size"))?;
        let delay = image::Delay::from_numer_denom_ms(1000, fps.round().max(1.0) as u32);
        enc.encode_frame(image::Frame::from_parts(pic, 0, 0, delay))?;
    }

    drop(enc);

    Ok(out)
}

impl Run<'_> {
    fn save(&self, rel: &str, data: &[u8]) -> Result<()> {
        let path = self.plan.out.join(rel);
        std::fs::create_dir_all(path.parent().unwrap_or(&self.plan.out))?;
        std::fs::write(&path, data).map_err(|e| anyhow!("{}: {e}", path.display()))?;
        self.progress.written.fetch_add(1, Ordering::Relaxed);

        Ok(())
    }

    fn jobs(&self) -> Vec<Job> {
        let mut out = Vec::new();
        let wanted = |id: &u16| self.plan.only.as_ref().is_none_or(|l| l.contains(id));
        for &(what, format) in &self.plan.items {
            let timelines = what == What::Sounds && self.plan.only.is_none();
            if timelines {
                let sprites = self.stage.doc.chars.values().filter(|c| c.kind == Kind::Sprite).map(|c| Some(c.id));
                out.extend(std::iter::once(None).chain(sprites).map(|id| Job::Stream(format, id)));
            }

            match what {
                What::Scripts => {
                    let list = self.plan.scripts.clone().unwrap_or_else(|| (0..self.scripts.list.len()).collect());
                    out.extend(list.into_iter().map(|i| Job::Script(format, i)));
                }
                What::Frames if format == Format::Gif => out.push(Job::Frame(format, 0)),
                What::Frames => out.extend((0..self.stage.frame_count(None)).map(|f| Job::Frame(format, f))),
                What::Fla | What::Xfl | What::Xml => out.push(Job::Whole(what)),
                _ => out.extend(self.stage.doc.chars.values().filter(|c| what.holds(c.kind) && wanted(&c.id)).map(|c| Job::Char(format, c.id))),
            }
        }

        out
    }

    fn one(&self, job: &Job) -> Result<()> {
        match job {
            Job::Script(f, i) => self.script(*f, *i),
            Job::Char(f, id) => self.character(*f, *id).map_err(|e| anyhow!("{}: {e}", char_label(&self.stage.doc, *id))),
            Job::Frame(f, n) => self.frame(*f, *n),
            Job::Stream(f, id) => self.stream(*f, *id),
            Job::Whole(w) => self.whole(*w),
        }
    }

    fn stream(&self, f: Format, id: Option<u16>) -> Result<()> {
        let clip = match sound::stream(&self.stage.doc, id) {
            Some(c) => c,
            None => return Ok(()),
        };
        let label = match id {
            Some(id) => char_label(&self.stage.doc, id),
            None => "timeline".into(),
        };
        let (ext, data) = match f {
            Format::Wav => ("wav", clip.pcm()?.wav()),
            _ => clip.original()?,
        };

        self.save(&format!("sounds/{label}_stream.{ext}"), &data)
    }

    fn script(&self, f: Format, i: usize) -> Result<()> {
        let s = &self.scripts.list[i];
        if f == Format::Source {
            return self.save(&format!("scripts/{}.as", s.path), self.scripts.source(&self.stage.doc, s)?.as_bytes());
        }

        let text: String = self.scripts.pcode(&self.stage.doc, s)?.into_iter().map(|(n, _, code)| match n.is_empty() {
            true => code,
            false => format!("; {n}\n{code}\n"),
        }).collect();

        self.save(&format!("scripts/{}.pcode", s.path), text.as_bytes())
    }

    fn frame(&self, f: Format, n: usize) -> Result<()> {
        if f == Format::Svg {
            return self.save(&format!("frames/{}.svg", n + 1), svg::render_root(self.stage, n).as_bytes());
        }

        if f == Format::Gif {
            let list = (0..self.stage.frame_count(None)).into_par_iter().filter_map(|i| self.stage.render_root(i, self.plan.zoom, true)).collect();

            return self.save("frames/frames.gif", &gif(list, self.stage.doc.fps())?);
        }

        let pix = self.stage.render_root(n, self.plan.zoom, true).ok_or_else(|| anyhow!("the stage has no size"))?;

        self.save(&format!("frames/{}.png", n + 1), &pix.encode_png()?)
    }

    fn character(&self, f: Format, id: u16) -> Result<()> {
        let kind = self.stage.doc.chars[&id].kind;
        let base = format!("{}/{}", What::of(kind).folder(), char_label(&self.stage.doc, id));
        let drawn = matches!(f, Format::Png | Format::Svg | Format::Gif | Format::Sheet) && kind != Kind::Image;
        if drawn {
            return self.drawing(f, id, &base);
        }

        let (ext, data) = file_of(self.stage, f, id)?;

        self.save(&format!("{base}.{ext}"), &data)
    }

    fn drawing(&self, f: Format, id: u16, base: &str) -> Result<()> {
        let count = self.stage.frame_count(Some(id));
        let single = count == 1;
        let name = |n: usize, ext: &str| match single {
            true => format!("{base}.{ext}"),
            false => format!("{base}/{}.{ext}", n + 1),
        };
        let view = self.stage.full_bounds(id);
        if view.is_empty() {
            return Ok(());
        }

        match f {
            Format::Png => (0..count).into_par_iter().try_for_each(|n| match self.stage.render_char(id, n, view, self.plan.zoom) {
                Some(p) => self.save(&name(n, "png"), &p.encode_png()?),
                None => Ok(()),
            }),
            Format::Svg => (0..count).into_par_iter().try_for_each(|n| match svg::render(self.stage, id, n) {
                Some(s) => self.save(&name(n, "svg"), s.as_bytes()),
                None => Ok(()),
            }),
            Format::Gif => {
                let list = (0..count).into_par_iter().filter_map(|n| self.stage.render_char(id, n, view, self.plan.zoom)).collect();

                self.save(&format!("{base}.gif"), &gif(list, self.stage.doc.fps())?)
            }
            _ => {
                let file = base.rsplit('/').next().unwrap_or("sheet");
                let (pix, json) = sheet::pack(&sheet::cells(self.stage, id, self.plan.zoom), &format!("{file}.png"))?;
                self.save(&format!("{base}.png"), &pix.encode_png()?)?;

                self.save(&format!("{base}.json"), json.as_bytes())
            }
        }
    }

    fn whole(&self, what: What) -> Result<()> {
        let title = self.stage.doc.title();
        let stem = Path::new(&title).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "movie".into());
        if what == What::Xml {
            return self.save(&format!("{stem}.xml"), xml::write(&self.stage.doc).as_bytes());
        }

        let pack = xfl::build(self.stage, self.scripts)?;
        self.progress.problems.lock().extend(pack.notes.iter().cloned());
        for (p, text) in &pack.classes {
            self.save(p, text.as_bytes())?;
        }

        if what == What::Fla {
            return self.save(&format!("{stem}.fla"), &pack.fla()?);
        }

        for (p, data) in &pack.files {
            self.save(&format!("{stem}/{p}"), data)?;
        }

        self.save(&format!("{stem}/{stem}.xfl"), b"PROXY-CS5")
    }
}

fn file_of(stage: &Stage, f: Format, id: u16) -> Result<(&'static str, Vec<u8>)> {
    let doc = &stage.doc;
    let kind = doc.chars[&id].kind;
    match f {
        Format::Png if kind == Kind::Image => Ok(("png", xfl::png(&bitmap::decode(doc, id)?)?)),
        Format::Original if kind == Kind::Image => {
            let tag = doc.char_tag(id).ok_or_else(|| anyhow!("no such character"))?;

            Ok(match bitmap::original(doc, tag)? {
                (Source::Jpeg, data) => ("jpg", data),
                (Source::Gif, data) => ("gif", data),
                (Source::Png, data) => ("png", data),
                (Source::Lossless | Source::JpegAlpha, _) => ("png", xfl::png(&bitmap::decode(doc, id)?)?),
            })
        }
        Format::Original => sound::clip(doc, id)?.original(),
        Format::Wav => Ok(("wav", sound::clip(doc, id)?.pcm()?.wav())),
        Format::Ttf => {
            let font = stage.font(id).filter(|f| !f.glyphs.is_empty()).ok_or_else(|| anyhow!("no embedded glyphs"))?;

            Ok(("ttf", ttf::write(&font)))
        }
        Format::Plain | Format::Html => Ok(("txt", text_of(stage, id, f == Format::Html).into_bytes())),
        Format::Flv => Ok(("flv", video::extract(doc, id)?)),
        Format::Bin => match doc.parse_char(id) {
            Some(Tag::DefineBinaryData(b)) => Ok((binary_ext(b.data), b.data.to_vec())),
            _ => Err(anyhow!("not binary data")),
        },
        _ => Err(anyhow!("{} isn't available for this", f.label())),
    }
}

pub fn is_export(stage: &Stage, id: u16, ext: &str, data: &[u8]) -> bool {
    let kind = stage.doc.chars[&id].kind;
    if kind == Kind::Shape {
        let view = stage.full_bounds(id);

        return match ext {
            "svg" => svg::render(stage, id, 0).is_some_and(|s| s.as_bytes() == data),
            "png" => {
                let wide = import::size_of(data).map_or(0, |s| s.0);
                let mut shots = ZOOMS.iter().map_while(|z| stage.render_char(id, 0, view, *z).filter(|p| p.width() <= wide));

                shots.any(|p| p.width() == wide && p.encode_png().is_ok_and(|p| p == data))
            }
            _ => false,
        };
    }

    What::of(kind).formats().iter().filter(|f| **f != Format::Svg).any(|f| file_of(stage, *f, id).is_ok_and(|(e, d)| e == ext && d == data))
}

pub fn binary_ext(data: &[u8]) -> &'static str {
    match data.get(..3) {
        Some(b"FWS" | b"CWS" | b"ZWS") => "swf",
        Some(b"\x89PN") => "png",
        Some(b"\xff\xd8\xff") => "jpg",
        Some(b"GIF") => "gif",
        Some(b"ID3") => "mp3",
        Some(b"<?x") => "xml",
        _ => "bin",
    }
}

pub fn text_of(stage: &Stage, id: u16, html: bool) -> String {
    match stage.doc.parse_char(id) {
        Some(Tag::DefineText(t) | Tag::DefineText2(t)) => font::static_string(&t, stage),
        Some(Tag::DefineEditText(t)) => {
            let raw = t.initial_text().map(|s| stage.doc.text(s)).unwrap_or_default();
            if html || !t.is_html() {
                return raw;
            }

            font::runs(&stage.doc, &t).into_iter().map(|r| r.text).collect()
        }
        _ => String::new(),
    }
}

pub fn run(stage: &Stage, scripts: &Scripts, plan: &Plan, progress: &Progress) {
    let r = Run { stage, scripts, plan, progress };
    let jobs = r.jobs();
    progress.total.store(jobs.len(), Ordering::Relaxed);
    jobs.par_iter().for_each(|j| {
        if progress.stop.load(Ordering::Relaxed) {
            return;
        }

        if let Err(e) = r.one(j) {
            progress.problems.lock().push(e.to_string());
        }

        progress.done.fetch_add(1, Ordering::Relaxed);
    });
}
