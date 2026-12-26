use std::path::Path;

use anyhow::{Result, anyhow, bail};
use swf::{Color, EditText, Sprite, SwfStr, Tag, TagCode, Twips};

use crate::document::{Document, Kind, RawTag};
use crate::edit::encode;
use crate::font::FontData;
use crate::import;

pub const FILES: [&str; 13] = ["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "mp3", "wav", "ogg", "flac", "ttf", "otf"];

impl Document {
    fn first_spot(&self) -> usize {
        let stop = |t: &RawTag| matches!(t.kind(), Some(TagCode::ShowFrame | TagCode::SymbolClass | TagCode::DoAbc | TagCode::DoAbc2 | TagCode::DoAction | TagCode::DoInitAction)) || t.kind() == Some(TagCode::End);

        self.tags.iter().position(stop).unwrap_or(self.tags.len())
    }

    fn define(&mut self, tag: RawTag) {
        let at = self.first_spot();
        self.insert_tag(None, at, tag);
    }

    pub fn add_file(&mut self, path: &Path) -> Result<u16> {
        let data = std::fs::read(path)?;
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();

        self.add_bytes(&data, &ext, &name)
    }

    pub fn add_bytes(&mut self, data: &[u8], ext: &str, name: &str) -> Result<u16> {
        let id = self.free_id()?;
        let v = self.version();
        match ext {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" => return self.add_picture(id, data),
            "svg" => import::svg_in(self, id, None, &String::from_utf8_lossy(data))?.into_iter().for_each(|t| self.define(t)),
            "mp3" | "wav" | "ogg" | "flac" => {
                self.define(import::sound(id, data, v)?);
                self.name_new(id, name)?;
            }
            "ttf" | "otf" => self.define(import::new_font(id, data, v)?),
            _ => {
                let body = [&id.to_le_bytes()[..], &[0; 4], data].concat();
                self.define(RawTag::new(TagCode::DefineBinaryData as u16, &body));
            }
        }

        Ok(id)
    }

    fn add_picture(&mut self, pic: u16, data: &[u8]) -> Result<u16> {
        let v = self.version();
        let size = import::size_of(data)?;
        self.define(import::image(pic, data, v)?);
        let id = self.free_id()?;
        self.define(encode(&import::bitmap_shape(id, pic, size, import::pixels(size.0, size.1)), v)?);

        Ok(id)
    }

    fn name_new(&mut self, id: u16, name: &str) -> Result<()> {
        let taken = name.is_empty() || self.names.values().any(|n| n == name);
        if self.as3 || taken {
            return Ok(());
        }

        self.set_name(id, name)
    }

    pub fn add_sprite(&mut self) -> Result<u16> {
        let id = self.free_id()?;
        let tag = encode(&Tag::DefineSprite(Sprite { id, num_frames: 1, tags: vec![Tag::ShowFrame] }), self.version())?;
        self.define(tag);

        Ok(id)
    }

    pub fn add_field(&mut self, text: &str) -> Result<u16> {
        let id = self.free_id()?;
        let v = self.version();
        let fits = |f: &FontData| text.encode_utf16().all(|c| f.index_of(c).is_some());
        let font = self.chars.values().filter(|c| c.kind == Kind::Font).find(|c| FontData::load(self, c.id).is_some_and(|f| fits(&f))).map(|c| c.id);
        let raw = SwfStr::encoding_for_version(v).encode(text).0.into_owned();
        let size = Twips::from_pixels(16.0);
        let mut field = EditText::new().with_id(id).with_bounds(import::pixels(160, 24)).with_color(Some(Color::BLACK)).with_initial_text(Some(SwfStr::from_bytes(&raw))).with_is_read_only(true);
        if let Some(f) = font {
            field = field.with_font_id(f, size).with_use_outlines(true);
        }

        self.define(encode(&Tag::DefineEditText(Box::new(field)), v)?);

        Ok(id)
    }

    pub fn copy_char(&mut self, id: u16) -> Result<u16> {
        let new = self.free_id()?;
        let c = self.chars.get(&id).ok_or_else(|| anyhow!("no character {id}"))?;
        let at = c.tag;
        let mut body = self.tags[at].body().to_vec();
        if body.len() < 2 {
            bail!("that item is empty");
        }

        body[..2].copy_from_slice(&new.to_le_bytes());
        let tag = RawTag::new(self.tags[at].code, &body);
        self.insert_tag(None, at + 1, tag);

        Ok(new)
    }
}
