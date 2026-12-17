use std::fmt::Write;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::document::{Document, RawTag};

const SPRITE: u16 = 39;

fn one(t: &RawTag, pad: usize, out: &mut String) {
    let space = "  ".repeat(pad);
    let id = t.lead_id().filter(|_| t.defines()).map(|i| format!(" id=\"{i}\"")).unwrap_or_default();
    if t.code == SPRITE && t.body().len() >= 4 {
        let frames = u16::from_le_bytes([t.body()[2], t.body()[3]]);
        let _ = writeln!(out, "{space}<sprite{id} frames=\"{frames}\">");
        t.kids().iter().for_each(|k| one(k, pad + 1, out));
        let _ = writeln!(out, "{space}</sprite>");
        return;
    }

    let body = STANDARD.encode(t.body());
    let _ = match body.is_empty() {
        true => writeln!(out, "{space}<tag code=\"{}\" name=\"{}\"/>", t.code, t.name()),
        false => writeln!(out, "{space}<tag code=\"{}\" name=\"{}\"{id}>{body}</tag>", t.code, t.name()),
    };
}

pub fn write(doc: &Document) -> String {
    let h = &doc.header;
    let s = &h.stage_size;
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<swf version=\"{}\" compression=\"{}\" xmin=\"{}\" ymin=\"{}\" xmax=\"{}\" ymax=\"{}\" rate=\"{}\" frames=\"{}\">\n",
        h.version, format!("{:?}", h.compression).to_lowercase(), s.x_min.get(), s.y_min.get(), s.x_max.get(), s.y_max.get(), h.frame_rate.get(), h.num_frames
    );
    doc.tags.iter().for_each(|t| one(t, 1, &mut out));
    out.push_str("</swf>\n");

    out
}

fn attr<'a>(head: &'a str, name: &str) -> Result<&'a str> {
    let at = head.find(&format!(" {name}=\"")).ok_or_else(|| anyhow!("<{head}> has no {name}"))? + name.len() + 3;

    head[at..].split('"').next().ok_or_else(|| anyhow!("unclosed attribute {name}"))
}

pub fn read(text: &str) -> Result<Vec<u8>> {
    let mut header = None;
    let mut stack: Vec<Vec<u8>> = vec![Vec::new()];
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        let end = rest[at..].find('>').ok_or_else(|| anyhow!("unclosed element"))? + at;
        let head = &rest[at + 1..end];
        rest = &rest[end + 1..];
        let name = head.split([' ', '/']).find(|s| !s.is_empty()).unwrap_or("");
        match (name, head.starts_with('/')) {
            ("swf", false) => header = Some(head.to_string()),
            ("sprite", false) => {
                let id: u16 = attr(head, "id")?.parse()?;
                let frames: u16 = attr(head, "frames")?.parse()?;
                stack.push([id.to_le_bytes(), frames.to_le_bytes()].concat());
            }
            ("sprite", true) => {
                let body = stack.pop().unwrap_or_default();
                let up = stack.last_mut().ok_or_else(|| anyhow!("stray </sprite>"))?;
                up.extend(RawTag::new(SPRITE, &body).full());
            }
            ("tag", false) => {
                let body: String = match head.ends_with('/') {
                    true => String::new(),
                    false => rest.split('<').next().unwrap_or("").split_whitespace().collect(),
                };
                let tag = RawTag::new(attr(head, "code")?.parse()?, &STANDARD.decode(body)?);
                stack.last_mut().ok_or_else(|| anyhow!("tag outside of <swf>"))?.extend(tag.full());
            }
            _ => {}
        }
    }

    let head = header.ok_or_else(|| anyhow!("there is no <swf> element"))?;
    if stack.len() != 1 {
        bail!("a <sprite> is not closed");
    }

    let side = |n: &str| -> Result<swf::Twips> { Ok(swf::Twips::new(attr(&head, n)?.parse::<i32>()?)) };
    let h = swf::Header {
        compression: match attr(&head, "compression")? {
            "zlib" => swf::Compression::Zlib,
            "lzma" => swf::Compression::Lzma,
            _ => swf::Compression::None,
        },
        version: attr(&head, "version")?.parse()?,
        stage_size: swf::Rectangle { x_min: side("xmin")?, y_min: side("ymin")?, x_max: side("xmax")?, y_max: side("ymax")? },
        frame_rate: swf::Fixed8::from_bits(attr(&head, "rate")?.parse()?),
        num_frames: attr(&head, "frames")?.parse()?,
    };
    let mut out = Vec::new();
    swf::write::write_swf_raw_tags(&h, &stack[0], &mut out).map_err(|e| anyhow!("writing SWF: {e}"))?;

    Ok(out)
}
