use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use flash_lso::read::Reader;
use flash_lso::types::{AMFVersion, Attribute, ClassDefinition, Element, Lso, ObjectId, ObjectValue, Value};
use flash_lso::write::write_to_bytes;

#[derive(Clone)]
pub struct Cookie {
    pub path: PathBuf,
    pub lso: Lso,
}

const LOST: &str = "this save file has values that can't be written back without losing something, so nothing was saved";
pub const KINDS: [&str; 6] = ["Number", "Text", "Yes or no", "Object", "Null", "Undefined"];

pub fn blank(kind: &str, version: AMFVersion) -> Value {
    match kind {
        "Number" => Value::Number(0.0),
        "Text" => Value::String(String::new()),
        "Yes or no" => Value::Bool(false),
        "Object" => {
            let class = ClassDefinition { name: String::new(), attributes: Attribute::Dynamic.into(), static_properties: Vec::new() };

            Value::Object { id: ObjectId::INVALID, data: ObjectValue { elements: Vec::new(), class_definition: (version == AMFVersion::AMF3).then_some(class) } }
        }
        "Undefined" => Value::Undefined,
        _ => Value::Null,
    }
}

pub fn kind(v: &Value) -> &'static str {
    match v {
        Value::Number(_) => "Number",
        Value::Integer(_) => "Integer",
        Value::Bool(_) => "Yes or no",
        Value::String(_) => "Text",
        Value::Object { .. } | Value::Custom(_) => "Object",
        Value::Null => "Null",
        Value::Undefined => "Undefined",
        Value::ECMAArray { .. } | Value::StrictArray { .. } => "Array",
        Value::Date { .. } => "Date",
        Value::XML { .. } => "XML",
        Value::AMF3(v) => kind(v),
        Value::ByteArray(_) => "Bytes",
        Value::VectorInt(_) | Value::VectorUInt(_) | Value::VectorDouble(_) | Value::VectorObject { .. } => "Vector",
        Value::Dictionary { .. } => "Dictionary",
        Value::Reference(_) | Value::Amf3ObjectReference(_) => "Link",
        Value::Unsupported => "Unknown",
    }
}

fn joined<T: ToString>(list: &[T]) -> String {
    list.iter().map(T::to_string).collect::<Vec<_>>().join(", ")
}

pub fn text(v: &Value) -> Option<String> {
    Some(match v {
        Value::Number(n) | Value::Date { time: n, .. } => n.to_string(),
        Value::Integer(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) | Value::XML { value: s, .. } => s.clone(),
        Value::AMF3(v) => return text(v),
        Value::ByteArray(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
        Value::VectorInt(l) => joined(&l.values),
        Value::VectorUInt(l) => joined(&l.values),
        Value::VectorDouble(l) => joined(&l.values),
        _ => return None,
    })
}

fn numbers<T: std::str::FromStr>(s: &str) -> Result<Vec<T>> {
    let parts = s.split(',').map(str::trim).filter(|p| !p.is_empty());

    parts.map(|p| p.parse().map_err(|_| anyhow!("{p} isn't a number that fits here"))).collect()
}

fn bytes(s: &str) -> Result<Vec<u8>> {
    let s: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    if s.len() % 2 != 0 {
        bail!("bytes need two digits each");
    }

    s.chunks(2).map(|c| u8::from_str_radix(&c.iter().collect::<String>(), 16).map_err(|_| anyhow!("{}{} isn't a byte", c[0], c[1]))).collect()
}

pub fn put(v: &mut Value, s: &str) -> Result<()> {
    let bad = || anyhow!("{s} doesn't fit here");
    match v {
        Value::Number(n) | Value::Date { time: n, .. } => *n = s.trim().parse().map_err(|_| bad())?,
        Value::Integer(n) => {
            let next = s.trim().parse().ok().filter(|n| (-(1 << 28)..1 << 28).contains(n));
            *n = next.ok_or_else(bad)?;
        }
        Value::Bool(b) => *b = s.trim().parse().map_err(|_| bad())?,
        Value::String(t) | Value::XML { value: t, .. } => *t = s.to_string(),
        Value::AMF3(v) => put(v, s)?,
        Value::ByteArray(b) => *b = bytes(s)?,
        Value::VectorInt(l) => l.values = numbers(s)?,
        Value::VectorUInt(l) => l.values = numbers(s)?,
        Value::VectorDouble(l) => l.values = numbers(s)?,
        _ => bail!("this value can't be typed in"),
    }

    Ok(())
}

pub fn fields(v: &mut Value) -> Option<&mut Vec<Element>> {
    match v {
        Value::Object { data, .. } => Some(&mut data.elements),
        Value::ECMAArray { data, .. } => Some(&mut data.elements),
        Value::Custom(c) => Some(&mut c.dynamic_elements),
        Value::AMF3(v) => fields(v),
        _ => None,
    }
}

pub fn items(v: &mut Value) -> Option<&mut Vec<Value>> {
    match v {
        Value::StrictArray { values, .. } => Some(values),
        Value::VectorObject { data, .. } => Some(&mut data.values),
        Value::ECMAArray { data, .. } => Some(&mut data.dense),
        Value::AMF3(v) => items(v),
        _ => None,
    }
}

pub fn fixed(v: &mut Value) -> Vec<(String, &mut Value)> {
    match v {
        Value::Custom(c) => c.elements.iter_mut().map(|e| (e.name.clone(), &mut e.value)).collect(),
        Value::Dictionary { data, .. } => data.elements.iter_mut().map(|e| (text(&e.key).unwrap_or_else(|| kind(&e.key).to_string()), &mut e.value)).collect(),
        Value::AMF3(v) => fixed(v),
        _ => Vec::new(),
    }
}

pub fn linked(v: &mut Value) -> bool {
    if matches!(v, Value::Reference(_) | Value::Amf3ObjectReference(_)) {
        return true;
    }

    fixed(v).into_iter().any(|(_, x)| linked(x)) || fields(v).is_some_and(|l| l.iter_mut().any(|e| linked(&mut e.value))) || items(v).is_some_and(|l| l.iter_mut().any(linked))
}

fn outline(v: &mut Value) -> String {
    let mut out = format!("{} {:?}", kind(v), text(v));
    for (n, x) in fixed(v) {
        out.push_str(&format!("({n} {})", outline(x)));
    }

    for e in fields(v).into_iter().flatten() {
        out.push_str(&format!("({} {})", e.name, outline(&mut e.value)));
    }

    for x in items(v).into_iter().flatten() {
        out.push_str(&format!("({})", outline(x)));
    }

    out
}

impl Cookie {
    pub fn read(path: &Path, data: &[u8]) -> Result<Cookie> {
        let lso = Reader::default().parse(data).map_err(|_| anyhow!("this isn't a Flash save file that can be read"))?;

        Ok(Cookie { path: path.to_path_buf(), lso })
    }

    pub fn open(path: &Path) -> Result<Cookie> {
        Cookie::read(path, &std::fs::read(path)?)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut lso = self.lso.clone();
        let made = std::panic::catch_unwind(AssertUnwindSafe(|| write_to_bytes(&mut lso).map_err(|e| anyhow!("writing the save file: {e}"))));

        let made = made.unwrap_or_else(|_| bail!("{LOST}"))?;
        let again = Cookie::read(&self.path, &made)?;
        match again.outline() == self.outline() {
            true => Ok(made),
            false => bail!("{LOST}"),
        }
    }

    fn outline(&self) -> Vec<String> {
        self.lso.body.clone().iter_mut().map(|e| format!("{} {}", e.name, outline(&mut e.value))).collect()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let part = path.with_extension("sol.part");
        std::fs::write(&part, self.to_bytes()?)?;
        std::fs::rename(part, path)?;

        Ok(())
    }

    pub fn linked(&mut self) -> bool {
        self.lso.body.iter_mut().any(|e| linked(&mut e.value))
    }
}
