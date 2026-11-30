//! Thin helpers over the official `plist` crate for untyped `plist::Value` round-trips.

use std::io::Cursor;

use base64::Engine as _;
use plist::Value;

/// Parses XML or binary (`bplist00`) plist bytes into an untyped value.
pub fn from_bytes(bytes: &[u8]) -> Result<Value, plist::Error> {
    Value::from_reader(Cursor::new(bytes))
}

pub fn to_bytes_xml(value: &Value) -> Result<Vec<u8>, plist::Error> {
    let mut out = Vec::new();
    value.to_writer_xml(&mut out)?;
    Ok(out)
}

pub fn to_bytes_bplist00(value: &Value) -> Result<Vec<u8>, plist::Error> {
    let mut out = Vec::new();
    value.to_writer_binary(&mut out)?;
    Ok(out)
}

pub fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .map_err(|e| format!("base64 decode: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_and_binary_round_trip() {
        let mut d = plist::Dictionary::new();
        d.insert("Key".into(), Value::String("v".into()));
        d.insert("N".into(), Value::Integer(7.into()));
        let v = Value::Dictionary(d);
        assert_eq!(from_bytes(&to_bytes_xml(&v).unwrap()).unwrap(), v);
        let bin = to_bytes_bplist00(&v).unwrap();
        assert!(bin.starts_with(b"bplist00"));
        assert_eq!(from_bytes(&bin).unwrap(), v);
    }

    #[test]
    fn base64_round_trip() {
        assert_eq!(base64_encode(b"hi"), "aGk=");
        assert_eq!(base64_decode(" aGk= ").unwrap(), b"hi");
    }
}
