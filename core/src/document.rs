use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use swf::{Color, Compression, Header, Tag, TagCode};

use crate::harman;
use crate::pack::Pack;

#[derive(Clone)]
pub struct RawTag {
    pub code: u16,
    buf: Arc<Vec<u8>>,
    start: usize,
    body: usize,
    end: usize,
}

impl RawTag {
    pub fn new(code: u16, body: &[u8]) -> RawTag {
        let mut out = Vec::with_capacity(body.len() + 6);
        let short = body.len() < 0x3f && !needs_long(code);
        let size = match short {
            true => body.len() as u16,
            false => 0x3f,
        };
        out.extend_from_slice(&((code << 6) | size).to_le_bytes());
        if !short {
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        }

        let at = out.len();
        out.extend_from_slice(body);
        let end = out.len();

        RawTag { code, buf: Arc::new(out), start: 0, body: at, end }
    }

    pub fn full(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    pub fn body(&self) -> &[u8] {
        &self.buf[self.body..self.end]
    }

    pub fn around(&self, part: &[u8]) -> Option<(&[u8], usize)> {
        let at = (part.as_ptr() as usize).checked_sub(self.buf.as_ptr() as usize)?;

        (at + part.len() <= self.buf.len()).then(|| (self.buf.as_slice(), at))
    }

    pub fn kind(&self) -> Option<TagCode> {
        TagCode::from_u16(self.code)
    }

    pub fn name(&self) -> String {
        TagCode::format(self.code)
    }

    pub fn parse(&self, version: u8) -> Result<Tag<'_>> {
        swf::read::Reader::new(self.full(), version).read_tag().map_err(|e| anyhow!("{}: {e}", self.name()))
    }

    pub fn lead_id(&self) -> Option<u16> {
        let b = self.body();

        (b.len() >= 2).then(|| u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn defines(&self) -> bool {
        self.kind().and_then(Kind::of).is_some()
    }

    pub fn kids(&self) -> Vec<RawTag> {
        match self.kind() {
            Some(TagCode::DefineSprite) if self.end - self.body >= 4 => split(&self.buf, self.body + 4, self.end),
            _ => Vec::new(),
        }
    }
}

fn needs_long(code: u16) -> bool {
    matches!(
        TagCode::from_u16(code),
        Some(TagCode::DefineBits | TagCode::DefineBitsJpeg2 | TagCode::DefineBitsJpeg3 | TagCode::DefineBitsJpeg4 | TagCode::DefineBitsLossless | TagCode::DefineBitsLossless2 | TagCode::SoundStreamBlock)
    )
}

fn split(buf: &Arc<Vec<u8>>, mut pos: usize, end: usize) -> Vec<RawTag> {
    let mut out = Vec::new();
    while pos + 2 <= end {
        let start = pos;
        let head = u16::from_le_bytes([buf[pos], buf[pos + 1]]);
        let mut len = (head & 0x3f) as usize;
        pos += 2;
        if len == 0x3f && pos + 4 > end {
            break;
        }

        if len == 0x3f {
            len = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
            pos += 4;
        }

        if len > end - pos {
            break;
        }

        out.push(RawTag { code: head >> 6, buf: buf.clone(), start, body: pos, end: pos + len });
        pos += len;
        if head >> 6 == 0 {
            break;
        }
    }

    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Shape,
    Morph,
    Sprite,
    Button,
    Image,
    Font,
    Text,
    EditText,
    Sound,
    Video,
    Binary,
}

impl Kind {
    pub const ALL: [Kind; 11] = [Kind::Shape, Kind::Morph, Kind::Sprite, Kind::Button, Kind::Image, Kind::Font, Kind::Text, Kind::EditText, Kind::Sound, Kind::Video, Kind::Binary];

    pub fn of(code: TagCode) -> Option<Kind> {
        let kind = match code {
            TagCode::DefineShape | TagCode::DefineShape2 | TagCode::DefineShape3 | TagCode::DefineShape4 => Kind::Shape,
            TagCode::DefineMorphShape | TagCode::DefineMorphShape2 => Kind::Morph,
            TagCode::DefineSprite => Kind::Sprite,
            TagCode::DefineButton | TagCode::DefineButton2 => Kind::Button,
            TagCode::DefineBits | TagCode::DefineBitsJpeg2 | TagCode::DefineBitsJpeg3 | TagCode::DefineBitsJpeg4 | TagCode::DefineBitsLossless | TagCode::DefineBitsLossless2 => Kind::Image,
            TagCode::DefineFont | TagCode::DefineFont2 | TagCode::DefineFont3 | TagCode::DefineFont4 => Kind::Font,
            TagCode::DefineText | TagCode::DefineText2 => Kind::Text,
            TagCode::DefineEditText => Kind::EditText,
            TagCode::DefineSound => Kind::Sound,
            TagCode::DefineVideoStream => Kind::Video,
            TagCode::DefineBinaryData => Kind::Binary,
            _ => return None,
        };

        Some(kind)
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Shape => "shape",
            Kind::Morph => "morph",
            Kind::Sprite => "sprite",
            Kind::Button => "button",
            Kind::Image => "image",
            Kind::Font => "font",
            Kind::Text => "text",
            Kind::EditText => "field",
            Kind::Sound => "sound",
            Kind::Video => "video",
            Kind::Binary => "binary",
        }
    }
}

#[derive(Clone)]
pub struct Character {
    pub id: u16,
    pub kind: Kind,
    pub tag: usize,
    pub name: Option<String>,
}

#[derive(Clone)]
pub struct Document {
    pub pack: Option<Arc<Pack>>,
    pub path: PathBuf,
    pub header: Header,
    pub background: Option<Color>,
    pub as3: bool,
    pub tags: Vec<RawTag>,
    pub chars: BTreeMap<u16, Character>,
    pub names: HashMap<u16, String>,
    pub packed_len: usize,
    pub raw_len: usize,
}

impl Document {
    pub fn open(path: &Path) -> Result<Document> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;

        Document::from_bytes(path, &data)
    }

    pub fn from_bytes(path: &Path, data: &[u8]) -> Result<Document> {
        let (pack, inner) = match data.starts_with(b"PK\x03\x04") {
            true => Pack::open(data).map(|(p, d)| (Some(Arc::new(p)), Cow::Owned(d)))?,
            false => (None, Cow::Borrowed(data)),
        };
        let open = match harman::is_locked(&inner) {
            true => Cow::Owned(harman::unlock(&inner)?),
            false => inner,
        };
        let swf = swf::decompress_swf(&open[..]).map_err(|e| anyhow!("not a readable SWF: {e}"))?;
        let header = swf.header.swf_header().clone();
        let background = swf.header.background_color();
        let as3 = swf.header.is_action_script_3();
        let raw_len = swf.data.len();
        let buf = Arc::new(swf.data);
        let tags = split(&buf, 0, raw_len);

        let mut doc = Document { pack, path: path.to_path_buf(), header, background, as3, tags, chars: BTreeMap::new(), names: HashMap::new(), packed_len: data.len(), raw_len };
        doc.reindex();

        Ok(doc)
    }

    pub fn title(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn version(&self) -> u8 {
        self.header.version
    }

    pub fn fps(&self) -> f64 {
        self.header.frame_rate.to_f64()
    }

    pub fn text(&self, s: &swf::SwfStr) -> String {
        s.to_string_lossy(swf::SwfStr::encoding_for_version(self.version()))
    }

    pub fn reindex(&mut self) {
        let mut chars = BTreeMap::new();
        let mut names = HashMap::new();
        for (idx, tag) in self.tags.iter().enumerate() {
            if matches!(tag.kind(), Some(TagCode::ExportAssets | TagCode::SymbolClass)) {
                self.collect_names(tag, &mut names);
            }

            let found = tag.kind().and_then(Kind::of).zip(tag.lead_id());
            if let Some((kind, id)) = found {
                chars.entry(id).or_insert(Character { id, kind, tag: idx, name: None });
            }
        }

        for (id, name) in &names {
            if let Some(ch) = chars.get_mut(id) {
                ch.name = Some(name.clone());
            }
        }

        self.chars = chars;
        self.names = names;
    }

    fn collect_names(&self, tag: &RawTag, names: &mut HashMap<u16, String>) {
        match tag.parse(self.version()) {
            Ok(Tag::ExportAssets(list)) => names.extend(list.iter().map(|a| (a.id, self.text(a.name)))),
            Ok(Tag::SymbolClass(list)) => names.extend(list.iter().map(|a| (a.id, self.text(a.class_name)))),
            _ => {}
        }
    }

    pub fn char_tag(&self, id: u16) -> Option<&RawTag> {
        self.chars.get(&id).map(|c| &self.tags[c.tag])
    }

    pub fn parse_char(&self, id: u16) -> Option<Tag<'_>> {
        self.char_tag(id)?.parse(self.version()).ok()
    }

    pub fn find(&self, code: TagCode) -> Option<&RawTag> {
        self.tags.iter().find(|t| t.code == code as u16)
    }

    pub fn to_bytes(&self, compression: Compression) -> Result<Vec<u8>> {
        let mut header = self.header.clone();
        header.compression = compression;
        let body: Vec<u8> = self.tags.iter().flat_map(|t| t.full().iter().copied()).collect();
        let mut out = Vec::new();
        swf::write::write_swf_raw_tags(&header, &body, &mut out).map_err(|e| anyhow!("writing SWF: {e}"))?;

        Ok(out)
    }
}
