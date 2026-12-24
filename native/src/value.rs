// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Typed values: spec/F1-wire.md §3.3. Tags 6 (bytes) and 7 (map) are
// reserved and not valid in v1; any tag outside 0..=5 is `malformed`
// (there is no length prefix to skip by, so failing closed is designed).

use crate::error::{Error, Result};
use crate::wire::{
    encode_string, encode_varint, zigzag_decode, zigzag_encode, Reader, MAX_LIST_COUNT,
    MAX_STRING_BYTES, MAX_VALUE_DEPTH,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// Finite binary64 only. NaN/±Inf are not encodable in v1; -0.0 is
    /// non-canonical (encoders emit +0.0, decoders reject -0.0).
    Float(f64),
    Str(String),
    List(Vec<Value>),
}

impl Value {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode_into(&mut out, 0)?;
        Ok(out)
    }

    pub(crate) fn encode_into(&self, out: &mut Vec<u8>, list_depth: usize) -> Result<()> {
        match self {
            Value::Null => out.push(0),
            Value::Bool(b) => {
                out.push(1);
                out.push(*b as u8);
            }
            Value::Int(n) => {
                out.push(2);
                encode_varint(zigzag_encode(*n), out);
            }
            Value::Float(f) => {
                if !f.is_finite() {
                    return Err(Error::malformed("NaN/Inf float is not encodable in v1"));
                }
                // -0.0 normalises to +0.0 (F1 §3.3).
                let f = if *f == 0.0 { 0.0 } else { *f };
                out.push(3);
                out.extend_from_slice(&f.to_be_bytes());
            }
            Value::Str(s) => {
                if s.len() > MAX_STRING_BYTES {
                    return Err(Error::too_large(format!(
                        "string value is {} bytes, cap is {MAX_STRING_BYTES}",
                        s.len()
                    )));
                }
                out.push(4);
                encode_string(s, out);
            }
            Value::List(items) => {
                if list_depth + 1 > MAX_VALUE_DEPTH {
                    return Err(Error::too_large(format!(
                        "value nesting depth over {MAX_VALUE_DEPTH}"
                    )));
                }
                if items.len() > MAX_LIST_COUNT {
                    return Err(Error::too_large(format!(
                        "list count {} over cap {MAX_LIST_COUNT}",
                        items.len()
                    )));
                }
                out.push(5);
                encode_varint(items.len() as u64, out);
                for item in items {
                    item.encode_into(out, list_depth + 1)?;
                }
            }
        }
        Ok(())
    }

    /// Decode a value that must exactly consume `buf`.
    pub fn decode_exact(buf: &[u8]) -> Result<Value> {
        let mut r = Reader::new(buf);
        let v = Self::decode_from(&mut r, 0)?;
        r.finish("value")?;
        Ok(v)
    }

    pub(crate) fn decode_from(r: &mut Reader, list_depth: usize) -> Result<Value> {
        match r.byte()? {
            0 => Ok(Value::Null),
            1 => match r.byte()? {
                0 => Ok(Value::Bool(false)),
                1 => Ok(Value::Bool(true)),
                b => Err(Error::malformed(format!(
                    "bool byte must be 0 or 1, got {b}"
                ))),
            },
            2 => Ok(Value::Int(zigzag_decode(r.varint()?))),
            3 => {
                let raw = r.bytes(8)?;
                let mut bits = [0u8; 8];
                bits.copy_from_slice(raw);
                let f = f64::from_be_bytes(bits);
                if !f.is_finite() {
                    return Err(Error::malformed("NaN/Inf float is not valid in v1"));
                }
                if f == 0.0 && f.is_sign_negative() {
                    return Err(Error::malformed("-0.0 is non-canonical (emit +0.0)"));
                }
                Ok(Value::Float(f))
            }
            4 => Ok(Value::Str(r.string()?)),
            5 => {
                if list_depth + 1 > MAX_VALUE_DEPTH {
                    return Err(Error::too_large(format!(
                        "value nesting depth over {MAX_VALUE_DEPTH}"
                    )));
                }
                let n = r.count(MAX_LIST_COUNT, "list")?;
                // Each item needs at least 1 byte; a count that cannot
                // fit in the remaining payload is malformed, and we
                // never pre-allocate the claimed count.
                if n > r.remaining() {
                    return Err(Error::malformed("list count overruns payload"));
                }
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(Self::decode_from(r, list_depth + 1)?);
                }
                Ok(Value::List(items))
            }
            tag => Err(Error::malformed(format!(
                "value tag {tag} is reserved/unknown in v1"
            ))),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(s.to_owned())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(s)
    }
}
impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Value::Int(n)
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}
