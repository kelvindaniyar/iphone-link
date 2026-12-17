//! Pure-std Apple Property List (`plist` 1.8 compatible) XML parser & writer.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

pub type Dictionary = BTreeMap<String, Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integer {
    Signed(i64),
    Unsigned(u64),
}

impl Integer {
    pub fn as_signed(self) -> Option<i64> {
        match self {
            Integer::Signed(i) => Some(i),
            Integer::Unsigned(u) => i64::try_from(u).ok(),
        }
    }

    pub fn as_unsigned(self) -> Option<u64> {
        match self {
            Integer::Unsigned(u) => Some(u),
            Integer::Signed(i) if i >= 0 => Some(i as u64),
            _ => None,
        }
    }
}

impl fmt::Display for Integer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Integer::Signed(i) => write!(f, "{i}"),
            Integer::Unsigned(u) => write!(f, "{u}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Array(Vec<Value>),
    Dictionary(Dictionary),
    Boolean(bool),
    Data(Vec<u8>),
    Date(String),
    Real(f64),
    Integer(Integer),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "plist error: {}", self.0)
    }
}

impl std::error::Error for Error {}

impl Value {
    pub fn as_dictionary(&self) -> Option<&Dictionary> {
        match self {
            Value::Dictionary(d) => Some(d),
            _ => None,
        }
    }

    pub fn as_dictionary_mut(&mut self) -> Option<&mut Dictionary> {
        match self {
            Value::Dictionary(d) => Some(d),
            _ => None,
        }
    }

    pub fn into_dictionary(self) -> Option<Dictionary> {
        match self {
            Value::Dictionary(d) => Some(d),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn as_boolean(&self) -> Option<bool> {
        match *self {
            Value::Boolean(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_data(&self) -> Option<&[u8]> {
        match self {
            Value::Data(d) => Some(d.as_slice()),
            _ => None,
        }
    }

    pub fn as_string(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_signed_integer(&self) -> Option<i64> {
        match *self {
            Value::Integer(i) => i.as_signed(),
            _ => None,
        }
    }

    pub fn as_unsigned_integer(&self) -> Option<u64> {
        match *self {
            Value::Integer(i) => i.as_unsigned(),
            _ => None,
        }
    }

    pub fn as_real(&self) -> Option<f64> {
        match *self {
            Value::Real(r) => Some(r),
            _ => None,
        }
    }

    pub fn to_writer_xml<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        write_xml_document(writer, self)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Boolean(v)
    }
}
impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Value::Integer(Integer::Signed(i64::from(v)))
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::Integer(Integer::Signed(v))
    }
}
impl From<u16> for Value {
    fn from(v: u16) -> Self {
        Value::Integer(Integer::Unsigned(u64::from(v)))
    }
}
impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Value::Integer(Integer::Unsigned(u64::from(v)))
    }
}
impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Value::Integer(Integer::Unsigned(v))
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Real(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::String(v.to_string())
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::String(v)
    }
}
impl From<Vec<u8>> for Value {
    fn from(v: Vec<u8>) -> Self {
        Value::Data(v)
    }
}
impl From<Dictionary> for Value {
    fn from(d: Dictionary) -> Self {
        Value::Dictionary(d)
    }
}
impl From<Vec<Value>> for Value {
    fn from(a: Vec<Value>) -> Self {
        Value::Array(a)
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, Error> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    if clean.len() % 4 != 0 {
        return Err(Error("invalid base64 length".into()));
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0]).ok_or_else(|| Error("invalid base64 char".into()))?;
        let b = val(chunk[1]).ok_or_else(|| Error("invalid base64 char".into()))?;
        let c = if chunk[2] == b'=' {
            None
        } else {
            Some(val(chunk[2]).ok_or_else(|| Error("invalid base64 char".into()))?)
        };
        let d = if chunk[3] == b'=' {
            None
        } else {
            Some(val(chunk[3]).ok_or_else(|| Error("invalid base64 char".into()))?)
        };
        out.push((a << 2) | (b >> 4));
        if let Some(cv) = c {
            out.push((b << 4) | (cv >> 2));
            if let Some(dv) = d {
                out.push((cv << 6) | dv);
            }
        }
    }
    Ok(out)
}

fn write_xml_value<W: Write>(w: &mut W, val: &Value, indent: usize) -> std::io::Result<()> {
    let pad = "\t".repeat(indent);
    match val {
        Value::Dictionary(dict) => {
            if dict.is_empty() {
                writeln!(w, "{pad}<dict/>")
            } else {
                writeln!(w, "{pad}<dict>")?;
                for (k, v) in dict {
                    writeln!(w, "{pad}\t<key>{}</key>", xml_escape(k))?;
                    write_xml_value(w, v, indent + 1)?;
                }
                writeln!(w, "{pad}</dict>")
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                writeln!(w, "{pad}<array/>")
            } else {
                writeln!(w, "{pad}<array>")?;
                for item in arr {
                    write_xml_value(w, item, indent + 1)?;
                }
                writeln!(w, "{pad}</array>")
            }
        }
        Value::Boolean(true) => writeln!(w, "{pad}<true/>"),
        Value::Boolean(false) => writeln!(w, "{pad}<false/>"),
        Value::Integer(i) => writeln!(w, "{pad}<integer>{i}</integer>"),
        Value::Real(r) => writeln!(w, "{pad}<real>{r}</real>"),
        Value::String(s) => writeln!(w, "{pad}<string>{}</string>", xml_escape(s)),
        Value::Date(d) => writeln!(w, "{pad}<date>{}</date>", xml_escape(d)),
        Value::Data(bytes) => writeln!(w, "{pad}<data>{}</data>", base64_encode(bytes)),
    }
}

fn write_xml_document<W: Write>(w: &mut W, val: &Value) -> Result<(), Error> {
    let io_err = |e: std::io::Error| Error(e.to_string());
    writeln!(w, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>").map_err(io_err)?;
    writeln!(
        w,
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">"
    )
    .map_err(io_err)?;
    writeln!(w, "<plist version=\"1.0\">").map_err(io_err)?;
    write_xml_value(w, val, 0).map_err(io_err)?;
    writeln!(w, "</plist>").map_err(io_err)?;
    Ok(())
}

pub fn to_bytes_xml(val: &Value) -> Result<Vec<u8>, Error> {
    let mut buf = Vec::new();
    write_xml_document(&mut buf, val)?;
    Ok(buf)
}

pub fn to_writer_xml<W: Write>(writer: &mut W, val: &Value) -> Result<(), Error> {
    write_xml_document(writer, val)
}

pub fn to_file_xml<P: AsRef<Path>>(path: P, val: &Value) -> Result<(), Error> {
    let mut f = File::create(path).map_err(|e| Error(e.to_string()))?;
    write_xml_document(&mut f, val)
}

struct XmlParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> XmlParser<'a> {
    fn skip_ws_and_comments(&mut self) {
        if self.pos == 0 && self.src.starts_with('\u{FEFF}') {
            self.pos += '\u{FEFF}'.len_utf8();
        }
        loop {
            while self.pos < self.src.len()
                && self.src.as_bytes()[self.pos].is_ascii_whitespace()
            {
                self.pos += 1;
            }
            if self.src[self.pos..].starts_with("<?") {
                if let Some(end) = self.src[self.pos..].find("?>") {
                    self.pos += end + 2;
                    continue;
                }
            }
            if self.src[self.pos..].starts_with("<!DOCTYPE") {
                if let Some(end) = self.src[self.pos..].find('>') {
                    self.pos += end + 1;
                    continue;
                }
            }
            if self.src[self.pos..].starts_with("<!--") {
                if let Some(end) = self.src[self.pos..].find("-->") {
                    self.pos += end + 3;
                    continue;
                }
            }
            break;
        }
    }

    fn read_tag_name(&mut self) -> Result<(String, bool, bool), Error> {
        self.skip_ws_and_comments();
        if !self.src[self.pos..].starts_with('<') {
            return Err(Error(format!("expected '<' at {}", self.pos)));
        }
        let end = self.src[self.pos + 1..]
            .find('>')
            .ok_or_else(|| Error("unterminated tag".into()))?;
        let raw = self.src[self.pos + 1..self.pos + 1 + end].trim();
        self.pos += 1 + end + 1;
        let is_close = raw.starts_with('/');
        let is_self_close = raw.ends_with('/');
        let inner = raw.trim_start_matches('/').trim_end_matches('/').trim();
        let name = inner.split_whitespace().next().unwrap_or("").to_string();
        Ok((name, is_close, is_self_close))
    }

    fn read_until_close(&mut self, tag: &str) -> Result<String, Error> {
        let close = format!("</{tag}>");
        let end = self.src[self.pos..]
            .find(&close)
            .ok_or_else(|| Error(format!("missing closing tag </{tag}>")))?;
        let body = &self.src[self.pos..self.pos + end];
        self.pos += end + close.len();
        Ok(xml_unescape(body))
    }

    fn parse_element(&mut self) -> Result<Value, Error> {
        let (tag, is_close, is_self_close) = self.read_tag_name()?;
        if is_close {
            return Err(Error(format!("unexpected closing tag </{tag}>")));
        }
        match tag.as_str() {
            "plist" => {
                let val = self.parse_element()?;
                let _ = self.read_tag_name();
                Ok(val)
            }
            "true" => {
                if !is_self_close {
                    let _ = self.read_until_close("true")?;
                }
                Ok(Value::Boolean(true))
            }
            "false" => {
                if !is_self_close {
                    let _ = self.read_until_close("false")?;
                }
                Ok(Value::Boolean(false))
            }
            "string" => {
                if is_self_close {
                    Ok(Value::String(String::new()))
                } else {
                    Ok(Value::String(self.read_until_close("string")?))
                }
            }
            "integer" => {
                if is_self_close {
                    return Ok(Value::Integer(Integer::Unsigned(0)));
                }
                let txt = self.read_until_close("integer")?;
                let s = txt.trim();
                if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    let u = u64::from_str_radix(hex, 16)
                        .map_err(|_| Error(format!("invalid hex integer: {s}")))?;
                    Ok(Value::Integer(Integer::Unsigned(u)))
                } else if s.starts_with('-') {
                    let i = s
                        .parse::<i64>()
                        .map_err(|_| Error(format!("invalid signed integer: {s}")))?;
                    Ok(Value::Integer(Integer::Signed(i)))
                } else {
                    let u = s
                        .parse::<u64>()
                        .map_err(|_| Error(format!("invalid unsigned integer: {s}")))?;
                    Ok(Value::Integer(Integer::Unsigned(u)))
                }
            }
            "real" => {
                let txt = self.read_until_close("real")?;
                let r = txt
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| Error(format!("invalid real: {txt}")))?;
                Ok(Value::Real(r))
            }
            "date" => {
                if is_self_close {
                    Ok(Value::Date(String::new()))
                } else {
                    Ok(Value::Date(self.read_until_close("date")?))
                }
            }
            "data" => {
                if is_self_close {
                    Ok(Value::Data(Vec::new()))
                } else {
                    let b64 = self.read_until_close("data")?;
                    Ok(Value::Data(base64_decode(&b64)?))
                }
            }
            "dict" => {
                let mut dict = Dictionary::new();
                if is_self_close {
                    return Ok(Value::Dictionary(dict));
                }
                loop {
                    self.skip_ws_and_comments();
                    if self.src[self.pos..].starts_with("</dict>") {
                        self.pos += "</dict>".len();
                        return Ok(Value::Dictionary(dict));
                    }
                    let (ktag, kclose, kself) = self.read_tag_name()?;
                    if ktag != "key" || kclose {
                        return Err(Error(format!("expected <key> in dict, got <{ktag}>")));
                    }
                    let key = if kself {
                        String::new()
                    } else {
                        self.read_until_close("key")?
                    };
                    let val = self.parse_element()?;
                    dict.insert(key, val);
                }
            }
            "array" => {
                let mut arr = Vec::new();
                if is_self_close {
                    return Ok(Value::Array(arr));
                }
                loop {
                    self.skip_ws_and_comments();
                    if self.src[self.pos..].starts_with("</array>") {
                        self.pos += "</array>".len();
                        return Ok(Value::Array(arr));
                    }
                    arr.push(self.parse_element()?);
                }
            }
            other => Err(Error(format!("unsupported plist tag <{other}>"))),
        }
    }
}

fn read_be_uint(bytes: &[u8]) -> Result<u64, Error> {
    if bytes.is_empty() || bytes.len() > 8 {
        return Err(Error(format!("invalid bplist integer width: {}", bytes.len())));
    }
    let mut val = 0u64;
    for &b in bytes {
        val = (val << 8) | u64::from(b);
    }
    Ok(val)
}

fn decode_bplist00(bytes: &[u8]) -> Result<Value, Error> {
    if bytes.len() < 40 || !bytes.starts_with(b"bplist00") {
        return Err(Error("truncated or invalid bplist00 header".into()));
    }
    let trailer = &bytes[bytes.len() - 32..];
    let offset_size = trailer[6] as usize;
    let object_ref_size = trailer[7] as usize;
    let num_objects = read_be_uint(&trailer[8..16])? as usize;
    let top_object = read_be_uint(&trailer[16..24])? as usize;
    let offset_table_offset = read_be_uint(&trailer[24..32])? as usize;

    if offset_size == 0 || offset_size > 8 || object_ref_size == 0 || object_ref_size > 8 {
        return Err(Error("invalid bplist00 trailer sizes".into()));
    }
    let table_end = offset_table_offset
        .checked_add(num_objects.checked_mul(offset_size).ok_or_else(|| Error("bplist00 overflow".into()))?)
        .ok_or_else(|| Error("bplist00 table overflow".into()))?;
    if table_end > bytes.len() - 32 || top_object >= num_objects {
        return Err(Error("bplist00 offset table out of bounds".into()));
    }

    let mut offsets = Vec::with_capacity(num_objects);
    for i in 0..num_objects {
        let start = offset_table_offset + i * offset_size;
        let off = read_be_uint(&bytes[start..start + offset_size])? as usize;
        if off >= offset_table_offset {
            return Err(Error("bplist00 object offset out of bounds".into()));
        }
        offsets.push(off);
    }

    fn read_len(bytes: &[u8], pos: &mut usize, low: u8) -> Result<usize, Error> {
        if low != 0x0F {
            return Ok(low as usize);
        }
        let marker = *bytes
            .get(*pos)
            .ok_or_else(|| Error("bplist00 unexpected EOF reading length".into()))?;
        *pos += 1;
        if (marker & 0xF0) != 0x10 {
            return Err(Error("bplist00 expected integer marker for length".into()));
        }
        let nbytes = 1usize << (marker & 0x0F);
        let slice = bytes
            .get(*pos..*pos + nbytes)
            .ok_or_else(|| Error("bplist00 truncated length integer".into()))?;
        *pos += nbytes;
        Ok(read_be_uint(slice)? as usize)
    }

    fn decode_obj(
        bytes: &[u8],
        offsets: &[usize],
        obj_ref_size: usize,
        idx: usize,
        depth: usize,
    ) -> Result<Value, Error> {
        if depth > 64 {
            return Err(Error("bplist00 recursion limit exceeded".into()));
        }
        let mut pos = *offsets
            .get(idx)
            .ok_or_else(|| Error("bplist00 object index out of range".into()))?;
        let marker = *bytes
            .get(pos)
            .ok_or_else(|| Error("bplist00 truncated object marker".into()))?;
        pos += 1;
        let high = marker & 0xF0;
        let low = marker & 0x0F;
        match high {
            0x00 => match low {
                0x08 => Ok(Value::Boolean(false)),
                0x09 => Ok(Value::Boolean(true)),
                _ => Ok(Value::String(String::new())),
            },
            0x10 => {
                let nbytes = 1usize << low;
                let slice = bytes
                    .get(pos..pos + nbytes)
                    .ok_or_else(|| Error("bplist00 truncated integer".into()))?;
                if nbytes == 16 {
                    // Signed 128-bit or unsigned 64-bit stored in low 8 bytes
                    let val = read_be_uint(&slice[8..16])?;
                    Ok(Value::Integer(Integer::Unsigned(val)))
                } else if nbytes == 8 {
                    let raw = read_be_uint(slice)?;
                    if (raw & (1u64 << 63)) != 0 {
                        Ok(Value::Integer(Integer::Signed(raw as i64)))
                    } else {
                        Ok(Value::Integer(Integer::Unsigned(raw)))
                    }
                } else {
                    let raw = read_be_uint(slice)?;
                    Ok(Value::Integer(Integer::Unsigned(raw)))
                }
            }
            0x20 => {
                let nbytes = 1usize << low;
                let slice = bytes
                    .get(pos..pos + nbytes)
                    .ok_or_else(|| Error("bplist00 truncated real".into()))?;
                if nbytes == 4 {
                    Ok(Value::Real(f64::from(f32::from_be_bytes([
                        slice[0], slice[1], slice[2], slice[3],
                    ]))))
                } else if nbytes == 8 {
                    Ok(Value::Real(f64::from_be_bytes([
                        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6],
                        slice[7],
                    ])))
                } else {
                    Err(Error("bplist00 unsupported real size".into()))
                }
            }
            0x30 => {
                let slice = bytes
                    .get(pos..pos + 8)
                    .ok_or_else(|| Error("bplist00 truncated date".into()))?;
                let secs = f64::from_be_bytes([
                    slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
                ]);
                Ok(Value::Date(format!("{secs}")))
            }
            0x40 => {
                let len = read_len(bytes, &mut pos, low)?;
                let slice = bytes
                    .get(pos..pos + len)
                    .ok_or_else(|| Error("bplist00 truncated data".into()))?;
                Ok(Value::Data(slice.to_vec()))
            }
            0x50 => {
                let len = read_len(bytes, &mut pos, low)?;
                let slice = bytes
                    .get(pos..pos + len)
                    .ok_or_else(|| Error("bplist00 truncated ascii string".into()))?;
                Ok(Value::String(String::from_utf8_lossy(slice).into_owned()))
            }
            0x60 => {
                let chars = read_len(bytes, &mut pos, low)?;
                let byte_len = chars
                    .checked_mul(2)
                    .ok_or_else(|| Error("bplist00 utf16 overflow".into()))?;
                let slice = bytes
                    .get(pos..pos + byte_len)
                    .ok_or_else(|| Error("bplist00 truncated utf16 string".into()))?;
                let units: Vec<u16> = slice
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                Ok(Value::String(String::from_utf16_lossy(&units)))
            }
            0x70 => {
                // Modern Apple CFBinaryPList UTF-8 string marker (0x7n)
                let len = read_len(bytes, &mut pos, low)?;
                let slice = bytes
                    .get(pos..pos + len)
                    .ok_or_else(|| Error("bplist00 truncated utf8 string".into()))?;
                Ok(Value::String(String::from_utf8_lossy(slice).into_owned()))
            }
            0x80 => {
                let nbytes = (low as usize) + 1;
                let slice = bytes
                    .get(pos..pos + nbytes)
                    .ok_or_else(|| Error("bplist00 truncated uid".into()))?;
                Ok(Value::Integer(Integer::Unsigned(read_be_uint(slice)?)))
            }
            0xA0 | 0xC0 => {
                let count = read_len(bytes, &mut pos, low)?;
                let mut arr = Vec::with_capacity(count.min(4096));
                for i in 0..count {
                    let s = pos + i * obj_ref_size;
                    let ref_slice = bytes
                        .get(s..s + obj_ref_size)
                        .ok_or_else(|| Error("bplist00 truncated array ref".into()))?;
                    let child = read_be_uint(ref_slice)? as usize;
                    arr.push(decode_obj(bytes, offsets, obj_ref_size, child, depth + 1)?);
                }
                Ok(Value::Array(arr))
            }
            0xD0 => {
                let count = read_len(bytes, &mut pos, low)?;
                let keys_start = pos;
                let vals_start = pos
                    .checked_add(count.checked_mul(obj_ref_size).ok_or_else(|| Error("bplist00 dict overflow".into()))?)
                    .ok_or_else(|| Error("bplist00 dict overflow".into()))?;
                let mut dict = Dictionary::new();
                for i in 0..count {
                    let ks = keys_start + i * obj_ref_size;
                    let vs = vals_start + i * obj_ref_size;
                    let kref = read_be_uint(
                        bytes
                            .get(ks..ks + obj_ref_size)
                            .ok_or_else(|| Error("bplist00 truncated dict key ref".into()))?,
                    )? as usize;
                    let vref = read_be_uint(
                        bytes
                            .get(vs..vs + obj_ref_size)
                            .ok_or_else(|| Error("bplist00 truncated dict val ref".into()))?,
                    )? as usize;
                    let kval = decode_obj(bytes, offsets, obj_ref_size, kref, depth + 1)?;
                    let vval = decode_obj(bytes, offsets, obj_ref_size, vref, depth + 1)?;
                    if let Value::String(k) = kval {
                        dict.insert(k, vval);
                    }
                }
                Ok(Value::Dictionary(dict))
            }
            _ => Err(Error(format!("bplist00 unsupported marker 0x{marker:02x}"))),
        }
    }

    decode_obj(bytes, &offsets, object_ref_size, top_object, 0)
}

pub fn from_bytes(bytes: &[u8]) -> Result<Value, Error> {
    if bytes.starts_with(b"bplist00") {
        return decode_bplist00(bytes);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error("non-utf8 plist".into()))?;
    let mut p = XmlParser { src: text, pos: 0 };
    p.parse_element()
}

/// Encodes `val` into Apple's binary Property List (`bplist00`) wire format.
pub fn to_bytes_bplist00(val: &Value) -> Result<Vec<u8>, Error> {
    enum FlatNode {
        Bool(bool),
        Int(Integer),
        Real(f64),
        Date(f64),
        Data(Vec<u8>),
        Str(String),
        Array(Vec<usize>),
        Dict(Vec<(usize, usize)>),
    }

    fn flatten(v: &Value, nodes: &mut Vec<FlatNode>) -> usize {
        let idx = nodes.len();
        match v {
            Value::Boolean(b) => {
                nodes.push(FlatNode::Bool(*b));
                idx
            }
            Value::Integer(i) => {
                nodes.push(FlatNode::Int(*i));
                idx
            }
            Value::Real(r) => {
                nodes.push(FlatNode::Real(*r));
                idx
            }
            Value::Date(s) => {
                let secs = s.trim().parse::<f64>().unwrap_or(0.0);
                nodes.push(FlatNode::Date(secs));
                idx
            }
            Value::Data(d) => {
                nodes.push(FlatNode::Data(d.clone()));
                idx
            }
            Value::String(s) => {
                nodes.push(FlatNode::Str(s.clone()));
                idx
            }
            Value::Array(items) => {
                nodes.push(FlatNode::Array(Vec::new()));
                let mut refs = Vec::with_capacity(items.len());
                for item in items {
                    refs.push(flatten(item, nodes));
                }
                nodes[idx] = FlatNode::Array(refs);
                idx
            }
            Value::Dictionary(map) => {
                nodes.push(FlatNode::Dict(Vec::new()));
                let mut pairs = Vec::with_capacity(map.len());
                for (k, val) in map {
                    let k_idx = nodes.len();
                    nodes.push(FlatNode::Str(k.clone()));
                    let v_idx = flatten(val, nodes);
                    pairs.push((k_idx, v_idx));
                }
                nodes[idx] = FlatNode::Dict(pairs);
                idx
            }
        }
    }

    fn write_marker_len(out: &mut Vec<u8>, high: u8, len: usize) {
        if len < 15 {
            out.push(high | (len as u8));
        } else {
            out.push(high | 0x0F);
            write_be_int_obj(out, len as u64);
        }
    }

    fn write_be_int_obj(out: &mut Vec<u8>, u: u64) {
        if u <= u8::MAX as u64 {
            out.push(0x10);
            out.push(u as u8);
        } else if u <= u16::MAX as u64 {
            out.push(0x11);
            out.extend_from_slice(&(u as u16).to_be_bytes());
        } else if u <= u32::MAX as u64 {
            out.push(0x12);
            out.extend_from_slice(&(u as u32).to_be_bytes());
        } else if u <= i64::MAX as u64 {
            out.push(0x13);
            out.extend_from_slice(&u.to_be_bytes());
        } else {
            // Apple bplist00 spec: 0x13 is signed i64; unsigned u64 >= 2^63 MUST use 0x14 (16 bytes).
            out.push(0x14);
            out.extend_from_slice(&[0u8; 8]);
            out.extend_from_slice(&u.to_be_bytes());
        }
    }

    fn write_uint_width(out: &mut Vec<u8>, val: usize, width: usize) {
        let be = (val as u64).to_be_bytes();
        out.extend_from_slice(&be[8 - width..]);
    }

    let mut nodes = Vec::new();
    let top_object = flatten(val, &mut nodes);
    let num_objects = nodes.len();
    let obj_ref_size: usize = if num_objects <= 0xFF {
        1
    } else if num_objects <= 0xFFFF {
        2
    } else {
        4
    };

    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(b"bplist00");
    let mut offsets = Vec::with_capacity(num_objects);

    for node in &nodes {
        offsets.push(out.len());
        match node {
            FlatNode::Bool(false) => out.push(0x08),
            FlatNode::Bool(true) => out.push(0x09),
            FlatNode::Int(Integer::Unsigned(u)) => write_be_int_obj(&mut out, *u),
            FlatNode::Int(Integer::Signed(i)) => {
                if *i >= 0 {
                    write_be_int_obj(&mut out, *i as u64);
                } else {
                    out.push(0x13);
                    out.extend_from_slice(&i.to_be_bytes());
                }
            }
            FlatNode::Real(r) => {
                out.push(0x23);
                out.extend_from_slice(&r.to_be_bytes());
            }
            FlatNode::Date(secs) => {
                out.push(0x33);
                out.extend_from_slice(&secs.to_be_bytes());
            }
            FlatNode::Data(bytes) => {
                write_marker_len(&mut out, 0x40, bytes.len());
                out.extend_from_slice(bytes);
            }
            FlatNode::Str(s) => {
                if s.is_ascii() {
                    write_marker_len(&mut out, 0x50, s.len());
                    out.extend_from_slice(s.as_bytes());
                } else {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    write_marker_len(&mut out, 0x60, units.len());
                    for u in units {
                        out.extend_from_slice(&u.to_be_bytes());
                    }
                }
            }
            FlatNode::Array(refs) => {
                write_marker_len(&mut out, 0xA0, refs.len());
                for &r in refs {
                    write_uint_width(&mut out, r, obj_ref_size);
                }
            }
            FlatNode::Dict(pairs) => {
                write_marker_len(&mut out, 0xD0, pairs.len());
                for &(k_ref, _) in pairs {
                    write_uint_width(&mut out, k_ref, obj_ref_size);
                }
                for &(_, v_ref) in pairs {
                    write_uint_width(&mut out, v_ref, obj_ref_size);
                }
            }
        }
    }

    let offset_table_offset = out.len();
    let offset_size: usize = if offset_table_offset <= 0xFF {
        1
    } else if offset_table_offset <= 0xFFFF {
        2
    } else if offset_table_offset <= 0xFFFF_FFFF {
        4
    } else {
        8
    };

    for off in offsets {
        write_uint_width(&mut out, off, offset_size);
    }

    // 32-byte bplist00 trailer
    out.extend_from_slice(&[0u8; 6]);
    out.push(offset_size as u8);
    out.push(obj_ref_size as u8);
    out.extend_from_slice(&(num_objects as u64).to_be_bytes());
    out.extend_from_slice(&(top_object as u64).to_be_bytes());
    out.extend_from_slice(&(offset_table_offset as u64).to_be_bytes());
    Ok(out)
}

pub fn to_writer_binary<W: Write>(writer: &mut W, val: &Value) -> Result<(), Error> {
    let bytes = to_bytes_bplist00(val)?;
    writer
        .write_all(&bytes)
        .map_err(|e| Error(e.to_string()))
}

pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Value, Error> {
    let mut f = File::open(path).map_err(|e| Error(e.to_string()))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).map_err(|e| Error(e.to_string()))?;
    from_bytes(&buf)
}

pub trait PlistFromValue: Sized {
    fn from_value(v: &Value) -> Result<Self, Error>;
}

impl PlistFromValue for Value {
    fn from_value(v: &Value) -> Result<Self, Error> {
        Ok(v.clone())
    }
}

impl PlistFromValue for Dictionary {
    fn from_value(v: &Value) -> Result<Self, Error> {
        v.as_dictionary()
            .cloned()
            .ok_or_else(|| Error("expected plist dictionary".into()))
    }
}

pub fn from_value<T: PlistFromValue>(v: &Value) -> Result<T, Error> {
    T::from_value(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_xml_plist() {
        let mut d = Dictionary::new();
        d.insert("MessageType".into(), Value::String("ListDevices".into()));
        d.insert("DeviceID".into(), Value::from(7u32));
        d.insert("Ready".into(), Value::Boolean(true));
        d.insert("Blob".into(), Value::Data(b"hello".to_vec()));
        let bytes = to_bytes_xml(&Value::Dictionary(d)).unwrap();
        let parsed = from_bytes(&bytes).unwrap();
        let out = parsed.as_dictionary().unwrap();
        assert_eq!(out.get("MessageType").and_then(Value::as_string), Some("ListDevices"));
        assert_eq!(out.get("DeviceID").and_then(Value::as_unsigned_integer), Some(7));
        assert_eq!(out.get("Ready").and_then(Value::as_boolean), Some(true));
        assert_eq!(out.get("Blob").and_then(Value::as_data), Some(b"hello".as_slice()));
    }

    #[test]
    fn parse_apple_build_manifest_xml_and_large_u64() {
        let xml = "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
        <plist version=\"1.0\">\n\
        <dict>\n\
            <key>ApECID</key>\n\
            <integer>18446744073709551610</integer>\n\
            <key>EmptyDict</key><dict/>\n\
            <key>EmptyArr</key><array/>\n\
            <key>EmptyStr</key><string/>\n\
            <key>EmptyData</key><data/>\n\
            <key>BuildIdentities</key>\n\
            <array>\n\
                <dict>\n\
                    <key>Info</key>\n\
                    <dict>\n\
                        <key>Variant</key>\n\
                        <string>iOS Developer Disk Image Cryptex</string>\n\
                    </dict>\n\
                    <key>Manifest</key>\n\
                    <dict>\n\
                        <key>Cryptex1,SystemOS</key>\n\
                        <dict>\n\
                            <key>Digest</key>\n\
                            <data>\n\
                                SGVsbG8g\n\
                                V29ybGQ=\n\
                            </data>\n\
                            <key>Info</key>\n\
                            <dict><key>Personalize</key><true/></dict>\n\
                        </dict>\n\
                    </dict>\n\
                </dict>\n\
            </array>\n\
        </dict>\n\
        </plist>";
        let val = from_bytes(xml.as_bytes()).expect("parse Apple BuildManifest XML");
        let d = val.as_dictionary().unwrap();
        assert_eq!(
            d.get("ApECID").and_then(Value::as_unsigned_integer),
            Some(18446744073709551610u64)
        );
        assert!(d.get("EmptyDict").and_then(Value::as_dictionary).unwrap().is_empty());
        assert!(d.get("EmptyArr").and_then(Value::as_array).unwrap().is_empty());
        assert_eq!(d.get("EmptyStr").and_then(Value::as_string), Some(""));
        assert_eq!(d.get("EmptyData").and_then(Value::as_data), Some([].as_slice()));
        let ids = d.get("BuildIdentities").and_then(Value::as_array).unwrap();
        let digest = ids[0]
            .as_dictionary()
            .unwrap()
            .get("Manifest")
            .and_then(Value::as_dictionary)
            .unwrap()
            .get("Cryptex1,SystemOS")
            .and_then(Value::as_dictionary)
            .unwrap()
            .get("Digest")
            .and_then(Value::as_data)
            .unwrap();
        assert_eq!(digest, b"Hello World");
    }

    #[test]
    fn test_tahap252_bplist00_encode_decode_roundtrip_airplay_info() {
        let mut disp = Dictionary::new();
        disp.insert("width".into(), Value::from(1920u64));
        disp.insert("height".into(), Value::from(1080u64));
        disp.insert("refreshRate".into(), Value::Real(1.0 / 60.0));
        disp.insert("maxFPS".into(), Value::from(60u64));
        disp.insert("rotation".into(), Value::Boolean(false));

        let mut root = Dictionary::new();
        root.insert("deviceID".into(), Value::String("02:11:22:33:44:55".into()));
        root.insert("name".into(), Value::String("iPhone Link".into()));
        root.insert("model".into(), Value::String("AppleTV3,2".into()));
        root.insert("features".into(), Value::from(0x5A7F_FEE6u64));
        root.insert("hevc".into(), Value::Boolean(false));
        root.insert("pk".into(), Value::Data(vec![0xAB; 32]));
        root.insert("displays".into(), Value::Array(vec![Value::Dictionary(disp)]));
        root.insert("streamConnectionID".into(), Value::from((1u64 << 63) + 5));

        let encoded = to_bytes_bplist00(&Value::Dictionary(root.clone())).expect("encode bplist00");
        assert!(encoded.starts_with(b"bplist00"));
        let decoded = from_bytes(&encoded).expect("decode bplist00");
        let out = decoded.as_dictionary().expect("dict root");
        assert_eq!(out.get("name").and_then(Value::as_string), Some("iPhone Link"));
        assert_eq!(out.get("hevc").and_then(Value::as_boolean), Some(false));
        assert_eq!(out.get("features").and_then(Value::as_unsigned_integer), Some(0x5A7F_FEE6u64));
        assert_eq!(
            out.get("streamConnectionID").and_then(Value::as_unsigned_integer),
            Some((1u64 << 63) + 5)
        );
        assert_eq!(out.get("pk").and_then(Value::as_data), Some([0xAB; 32].as_slice()));
        let displays = out.get("displays").and_then(Value::as_array).unwrap();
        assert_eq!(displays.len(), 1);
        assert_eq!(
            displays[0].as_dictionary().unwrap().get("width").and_then(Value::as_unsigned_integer),
            Some(1920)
        );
    }

    #[test]
    fn test_tahap256_bplist00_airplay_info_and_setup_audio_exact_types() {
        // 1. Encode/decode full AirPlay /info-like nested Array<Dictionary> + 64-bit features + u64 > i64::MAX
        let mut fmt100 = Dictionary::new();
        fmt100.insert("type".into(), Value::from(100u64));
        fmt100.insert("audioInputFormats".into(), Value::from(0x03FF_FFFCu64));
        fmt100.insert("audioOutputFormats".into(), Value::from(0x03FF_FFFCu64));

        let mut lat100 = Dictionary::new();
        lat100.insert("type".into(), Value::from(100u64));
        lat100.insert("audioType".into(), Value::from("default"));
        lat100.insert("inputLatencyMicros".into(), Value::from(0u64));
        lat100.insert("outputLatencyMicros".into(), Value::Boolean(false));

        let mut st96 = Dictionary::new();
        st96.insert("type".into(), Value::from(96u64));
        st96.insert("dataPort".into(), Value::from(54321u64));
        st96.insert("controlPort".into(), Value::from(54322u64));

        let mut root = Dictionary::new();
        root.insert("features".into(), Value::from(0x0000_0400_5A7F_FEE6u64));
        root.insert("streamConnectionID".into(), Value::from(0xF1E2_D3C4_B5A6_9788u64));
        root.insert("signedNeg".into(), Value::from(-42i64));
        root.insert("audioFormats".into(), Value::Array(vec![Value::Dictionary(fmt100)]));
        root.insert("audioLatencies".into(), Value::Array(vec![Value::Dictionary(lat100)]));
        root.insert("streams".into(), Value::Array(vec![Value::Dictionary(st96)]));
        root.insert("keepAliveLowPower".into(), Value::Boolean(true));
        root.insert("initialVolume".into(), Value::Real(0.0));

        let encoded = to_bytes_bplist00(&Value::Dictionary(root)).expect("encode bplist00");
        assert!(encoded.starts_with(b"bplist00"));
        // Verify u64 > i64::MAX emitted exact Apple 0x14 16-byte integer marker!
        let mut needle = vec![0x14u8, 0, 0, 0, 0, 0, 0, 0, 0];
        needle.extend_from_slice(&0xF1E2_D3C4_B5A6_9788u64.to_be_bytes());
        assert!(
            encoded.windows(needle.len()).any(|w| w == needle.as_slice()),
            "u64 > i64::MAX must encode with Apple 0x14 16-byte marker"
        );

        let decoded = from_bytes(&encoded).expect("decode bplist00");
        let d = decoded.as_dictionary().unwrap();
        assert_eq!(d.get("features").and_then(Value::as_unsigned_integer), Some(0x0000_0400_5A7F_FEE6u64));
        assert_eq!(d.get("streamConnectionID").and_then(Value::as_unsigned_integer), Some(0xF1E2_D3C4_B5A6_9788u64));
        assert_eq!(d.get("signedNeg").and_then(Value::as_signed_integer), Some(-42));
        assert_eq!(d.get("keepAliveLowPower").and_then(Value::as_boolean), Some(true));
        assert_eq!(d.get("initialVolume").and_then(Value::as_real), Some(0.0));
        let st_arr = d.get("streams").and_then(Value::as_array).unwrap();
        let s0 = st_arr[0].as_dictionary().unwrap();
        assert_eq!(s0.get("type").and_then(Value::as_unsigned_integer), Some(96));
        assert_eq!(s0.get("dataPort").and_then(Value::as_unsigned_integer), Some(54321));
        assert_eq!(s0.get("controlPort").and_then(Value::as_unsigned_integer), Some(54322));

        // 2. Verify modern Apple CFBinaryPList 0x70 UTF-8 string marker decodes cleanly
        let mut utf8_bplist = Vec::new();
        utf8_bplist.extend_from_slice(b"bplist00");
        // Object 0: UTF-8 string "Alpha" -> marker 0x75 + b"Alpha" (offset 8)
        utf8_bplist.push(0x75);
        utf8_bplist.extend_from_slice(b"Alpha");
        let off_table = utf8_bplist.len() as u64;
        utf8_bplist.push(8u8); // offset of obj 0
        utf8_bplist.extend_from_slice(&[0u8; 6]);
        utf8_bplist.push(1); // offset_size
        utf8_bplist.push(1); // object_ref_size
        utf8_bplist.extend_from_slice(&1u64.to_be_bytes()); // num_objects
        utf8_bplist.extend_from_slice(&0u64.to_be_bytes()); // top_object
        utf8_bplist.extend_from_slice(&off_table.to_be_bytes());
        let parsed_utf8 = from_bytes(&utf8_bplist).expect("decode 0x70 UTF-8 bplist00");
        assert_eq!(parsed_utf8.as_string(), Some("Alpha"));
    }
}
