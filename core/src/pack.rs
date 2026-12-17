use std::io::{Cursor, Read, Write};

use anyhow::{Result, anyhow, bail};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

const MOVIE: &str = "library.swf";
const LIST: &str = "catalog.xml";

#[derive(Debug)]
pub struct Pack {
    data: Vec<u8>,
}

fn read(zip: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    zip.by_name(name)?.take(1 << 30).read_to_end(&mut out)?;

    Ok(out)
}

fn signed(list: &str, movie: &[u8]) -> String {
    let sum: String = Sha256::digest(movie).iter().map(|b| format!("{b:02x}")).collect();
    let mut out = String::new();
    let mut rest = list;
    while let Some(at) = rest.find("<digest ") {
        let end = rest[at..].find('>').map(|n| at + n).unwrap_or(rest.len());
        let tag = &rest[at..end];
        out.push_str(&rest[..at]);
        out.push_str(&with_sum(tag, &sum).unwrap_or_else(|| tag.to_string()));
        rest = &rest[end..];
    }

    out + rest
}

fn with_sum(tag: &str, sum: &str) -> Option<String> {
    if !tag.contains("SHA-256") || tag.contains("signed=\"true\"") {
        return None;
    }

    let from = tag.find("value=\"")? + 7;
    let to = from + tag[from..].find('"')?;

    Some(format!("{}{sum}{}", &tag[..from], &tag[to..]))
}

impl Pack {
    pub fn open(data: &[u8]) -> Result<(Pack, Vec<u8>)> {
        let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|e| anyhow!("reading the archive: {e}"))?;
        if zip.index_for_name(MOVIE).is_none() {
            bail!("this archive has no library.swf in it");
        }

        let movie = read(&mut zip, MOVIE)?;

        Ok((Pack { data: data.to_vec() }, movie))
    }

    pub fn with(&self, movie: &[u8]) -> Result<Vec<u8>> {
        let mut zip = ZipArchive::new(Cursor::new(self.data.as_slice()))?;
        let mut out = ZipWriter::new(Cursor::new(Vec::new()));
        let list = read(&mut zip, LIST).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        for i in 0..zip.len() {
            let name = zip.by_index_raw(i)?.name().to_string();
            let body = match name.as_str() {
                MOVIE => movie.to_vec(),
                LIST => signed(&list, movie).into_bytes(),
                _ => {
                    out.raw_copy_file(zip.by_index_raw(i)?)?;
                    continue;
                }
            };
            out.start_file(name, SimpleFileOptions::default())?;
            out.write_all(&body)?;
        }

        Ok(out.finish()?.into_inner())
    }
}
