//! AMF0, the encoding of RTMP's commands and metadata: numbers, booleans, strings, objects,
//! null and arrays. AMF3 is not used: the client asks for AMF0 in `connect`.

use anyhow::{Result, bail};

#[derive(Debug, Clone, PartialEq)]
pub enum Amf {
    Number(f64),
    Bool(bool),
    String(String),
    Object(Vec<(String, Amf)>),
    Null,
    Undefined,
    /// An associative array (`onMetaData`).
    EcmaArray(Vec<(String, Amf)>),
    StrictArray(Vec<Amf>),
}

const NUMBER: u8 = 0;
const BOOLEAN: u8 = 1;
const STRING: u8 = 2;
const OBJECT: u8 = 3;
const NULL: u8 = 5;
const UNDEFINED: u8 = 6;
const ECMA_ARRAY: u8 = 8;
const OBJECT_END: u8 = 9;
const STRICT_ARRAY: u8 = 10;
const DATE: u8 = 11;
const LONG_STRING: u8 = 12;

impl Amf {
    pub fn str(s: &str) -> Self {
        Amf::String(s.into())
    }

    /// An object's or array's property.
    pub fn get(&self, key: &str) -> Option<&Amf> {
        match self {
            Amf::Object(props) | Amf::EcmaArray(props) => {
                props.iter().find(|(k, _)| k == key).map(|(_, v)| v)
            }
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Amf::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Amf::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Amf::Number(n) => {
                out.push(NUMBER);
                out.extend(n.to_be_bytes());
            }
            Amf::Bool(b) => out.extend([BOOLEAN, *b as u8]),
            Amf::String(s) if s.len() > u16::MAX as usize => {
                out.push(LONG_STRING);
                out.extend((s.len() as u32).to_be_bytes());
                out.extend(s.as_bytes());
            }
            Amf::String(s) => {
                out.push(STRING);
                key(out, s);
            }
            Amf::Object(props) => {
                out.push(OBJECT);
                write_props(out, props);
            }
            Amf::Null => out.push(NULL),
            Amf::Undefined => out.push(UNDEFINED),
            Amf::EcmaArray(props) => {
                out.push(ECMA_ARRAY);
                out.extend((props.len() as u32).to_be_bytes());
                write_props(out, props);
            }
            Amf::StrictArray(values) => {
                out.push(STRICT_ARRAY);
                out.extend((values.len() as u32).to_be_bytes());
                for v in values {
                    v.write(out);
                }
            }
        }
    }
}

/// Values one after another, as a command or data message carries them.
pub fn encode(values: &[Amf]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in values {
        v.write(&mut out);
    }
    out
}

/// Every value in a command or data message.
pub fn decode(data: &[u8]) -> Result<Vec<Amf>> {
    let mut r = Reader { data, pos: 0 };
    let mut values = Vec::new();
    while r.pos < data.len() {
        values.push(r.value(0)?);
    }
    Ok(values)
}

fn key(out: &mut Vec<u8>, s: &str) {
    let s = &s.as_bytes()[..s.len().min(u16::MAX as usize)];
    out.extend((s.len() as u16).to_be_bytes());
    out.extend(s);
}

fn write_props(out: &mut Vec<u8>, props: &[(String, Amf)]) {
    for (k, v) in props {
        key(out, k);
        v.write(out);
    }
    out.extend([0, 0, OBJECT_END]);
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        if self.data.len() - self.pos < n {
            bail!("an AMF value ends early");
        }
        self.pos += n;
        Ok(&self.data[self.pos - n..self.pos])
    }

    fn u16(&mut self) -> Result<usize> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]) as usize)
    }

    fn u32(&mut self) -> Result<usize> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }

    fn string(&mut self, len: usize) -> Result<String> {
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }

    fn props(&mut self, depth: u32) -> Result<Vec<(String, Amf)>> {
        let mut props = Vec::new();
        loop {
            let len = self.u16()?;
            if len == 0 && self.data.get(self.pos) == Some(&OBJECT_END) {
                self.pos += 1;
                return Ok(props);
            }
            let k = self.string(len)?;
            props.push((k, self.value(depth + 1)?));
        }
    }

    fn value(&mut self, depth: u32) -> Result<Amf> {
        if depth > 16 {
            bail!("AMF nested too deeply");
        }
        Ok(match self.take(1)?[0] {
            NUMBER => {
                let b = self.take(8)?;
                Amf::Number(f64::from_be_bytes(b.try_into().unwrap()))
            }
            BOOLEAN => Amf::Bool(self.take(1)?[0] != 0),
            STRING => {
                let len = self.u16()?;
                Amf::String(self.string(len)?)
            }
            LONG_STRING => {
                let len = self.u32()?;
                Amf::String(self.string(len)?)
            }
            OBJECT => Amf::Object(self.props(depth)?),
            NULL => Amf::Null,
            UNDEFINED => Amf::Undefined,
            ECMA_ARRAY => {
                self.u32()?; // a count, not always right
                Amf::EcmaArray(self.props(depth)?)
            }
            STRICT_ARRAY => {
                let n = self.u32()?;
                let mut values = Vec::new();
                for _ in 0..n {
                    values.push(self.value(depth + 1)?);
                }
                Amf::StrictArray(values)
            }
            DATE => {
                let b = self.take(10)?;
                Amf::Number(f64::from_be_bytes(b[..8].try_into().unwrap()))
            }
            other => bail!("AMF type {other} is not understood"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_survive_a_round_trip() {
        let values = vec![
            Amf::str("connect"),
            Amf::Number(1.0),
            Amf::Object(vec![
                ("app".into(), Amf::str("live")),
                ("fpad".into(), Amf::Bool(false)),
                ("audioCodecs".into(), Amf::Number(3575.0)),
            ]),
            Amf::Null,
            Amf::Undefined,
            Amf::EcmaArray(vec![("width".into(), Amf::Number(1920.0))]),
            Amf::StrictArray(vec![Amf::Number(1.5), Amf::str("x")]),
        ];
        let bytes = encode(&values);
        assert_eq!(decode(&bytes).unwrap(), values);
        assert_eq!(values[2].get("app").and_then(Amf::as_str), Some("live"));
    }

    /// `_result` for `createStream` as servers send it, byte for byte.
    #[test]
    fn reads_what_servers_send() {
        let bytes = [
            0x02, 0x00, 0x07, b'_', b'r', b'e', b's', b'u', b'l', b't', // "_result"
            0x00, 0x40, 0x10, 0, 0, 0, 0, 0, 0,    // 4.0
            0x05, // null
            0x00, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0, // 1.0
        ];
        let values = decode(&bytes).unwrap();
        assert_eq!(
            values,
            [
                Amf::str("_result"),
                Amf::Number(4.0),
                Amf::Null,
                Amf::Number(1.0)
            ]
        );
        assert!(decode(&bytes[..12]).is_err(), "cut short");
    }
}
