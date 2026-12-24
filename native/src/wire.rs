// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Canonical primitives: spec/F1-wire.md §3 (varint, string, identifiers)
// and hard limits §7. Canonical form is the only form: decoders reject
// non-minimal/overflowing varints, invalid UTF-8, and over-cap lengths
// before allocating or reading the claimed body.

use crate::error::{Error, Result};

pub const MAX_FRAME_PAYLOAD: usize = 1_048_576; // 1 MiB
pub const MAX_STRING_BYTES: usize = 262_144; // 256 KiB
pub const MAX_LIST_COUNT: usize = 10_000;
pub const MAX_VALUE_DEPTH: usize = 64;
pub const MAX_TREE_NODES: usize = 10_000;
pub const MAX_TREE_DEPTH: usize = 64;
pub const MAX_PROPS_PER_NODE: usize = 64;
pub const MAX_CHILDREN_PER_NODE: usize = 1_000;
pub const MAX_NODE_ID_BYTES: usize = 128;
pub const MAX_PROP_KEY_BYTES: usize = 64;
pub const MAX_HANDLER_BYTES: usize = 64;
pub const MAX_TAG_NAME_BYTES: usize = 64;
pub const MAX_EVENT_INPUTS: usize = 64;
pub const MAX_DIFF_OPS: usize = 10_000;
pub const MAX_ERROR_BYTES: usize = 1_024; // 1 KiB
pub const MAX_HELLO_BYTES: usize = 64;

/// Append the canonical (minimal-length) unsigned LEB128 encoding of `n`.
pub fn encode_varint(n: u64, out: &mut Vec<u8>) {
    let mut n = n;
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub fn varint_bytes(n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint(n, &mut out);
    out
}

/// Decode one canonical varint from the front of `buf`.
/// Returns `(value, bytes_consumed)`. Rejects truncated, non-minimal,
/// overlong (>10 bytes), and overflowing (>u64) forms as `malformed`.
pub fn decode_varint(buf: &[u8]) -> Result<(u64, usize)> {
    let mut value: u64 = 0;
    for i in 0..10 {
        let Some(&b) = buf.get(i) else {
            return Err(Error::malformed("truncated varint"));
        };
        if i == 9 {
            // 10th byte: only 0x01 keeps the value within u64 (F1 §3.1).
            if b != 0x01 {
                return Err(Error::malformed("varint overflows u64"));
            }
            value |= 1u64 << 63;
            return Ok((value, 10));
        }
        value |= ((b & 0x7f) as u64) << (7 * i);
        if b & 0x80 == 0 {
            if i > 0 && b == 0 {
                return Err(Error::malformed("non-minimal varint"));
            }
            return Ok((value, i + 1));
        }
    }
    unreachable!("loop returns within 10 iterations")
}

/// Zigzag encode (F1 §3.3): `(n << 1) ^ (n >> 63)` over i64.
pub fn zigzag_encode(n: i64) -> u64 {
    ((n as u64) << 1) ^ ((n >> 63) as u64)
}

/// Zigzag decode: `(u >> 1) ^ -(u & 1)`. Every u64 maps to an i64.
pub fn zigzag_decode(u: u64) -> i64 {
    ((u >> 1) as i64) ^ -((u & 1) as i64)
}

/// Identifier rule (F1 §3.2): no NUL or C0 controls. Length caps are
/// checked by callers (they differ per slot); empty is allowed here and
/// forbidden only where a grammar says so (tag name, handler, targets).
pub fn check_identifier(s: &str, what: &str) -> Result<()> {
    if s.chars().any(|c| (c as u32) < 0x20) {
        return Err(Error::malformed(format!(
            "{what} contains NUL or C0 control"
        )));
    }
    Ok(())
}

pub fn check_identifier_capped(s: &str, cap: usize, what: &str) -> Result<()> {
    if s.len() > cap {
        return Err(Error::too_large(format!(
            "{what} is {} bytes, cap is {cap}",
            s.len()
        )));
    }
    check_identifier(s, what)
}

pub fn encode_string(s: &str, out: &mut Vec<u8>) {
    encode_varint(s.len() as u64, out);
    out.extend_from_slice(s.as_bytes());
}

/// Cursor over a payload slice. All reads are bounds-checked; running
/// out of bytes is `malformed`, never a panic.
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }
    pub fn byte(&mut self) -> Result<u8> {
        let b = *self
            .buf
            .get(self.pos)
            .ok_or_else(|| Error::malformed("unexpected end of payload"))?;
        self.pos += 1;
        Ok(b)
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(Error::malformed("unexpected end of payload"));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub fn varint(&mut self) -> Result<u64> {
        let (v, n) = decode_varint(&self.buf[self.pos..])?;
        self.pos += n;
        Ok(v)
    }
    /// A count field with a hard cap: over cap is `too_large`, checked
    /// before the caller allocates or loops.
    pub fn count(&mut self, cap: usize, what: &str) -> Result<usize> {
        let n = self.varint()?;
        if n > cap as u64 {
            return Err(Error::too_large(format!("{what} count {n} over cap {cap}")));
        }
        Ok(n as usize)
    }
    /// Canonical string (§3.2) with a byte cap. Over cap is `too_large`
    /// and is rejected from the length alone, before reading the body;
    /// a length overrunning the payload is `malformed`.
    pub fn string_capped(&mut self, cap: usize, what: &str) -> Result<String> {
        let len = self.varint()?;
        if len > cap as u64 {
            return Err(Error::too_large(format!(
                "{what} declares {len} bytes, cap is {cap}"
            )));
        }
        let len = len as usize;
        if len > self.remaining() {
            return Err(Error::malformed(format!("{what} length overruns payload")));
        }
        let raw = self.bytes(len)?;
        match std::str::from_utf8(raw) {
            Ok(s) => Ok(s.to_owned()),
            Err(_) => Err(Error::malformed(format!("{what} is not valid UTF-8"))),
        }
    }
    pub fn string(&mut self) -> Result<String> {
        self.string_capped(MAX_STRING_BYTES, "string")
    }
    pub fn identifier(&mut self, cap: usize, what: &str) -> Result<String> {
        let s = self.string_capped(cap, what)?;
        check_identifier(&s, what)?;
        Ok(s)
    }
    /// Exact consumption (F1 §2): trailing bytes are `malformed`.
    pub fn finish(self, what: &str) -> Result<()> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(Error::malformed(format!(
                "trailing bytes after {what} ({} extra)",
                self.remaining()
            )))
        }
    }
}
