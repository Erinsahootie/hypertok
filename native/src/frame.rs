// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Erin and contributors
//
// Frames, site-session payloads, EVENT and ERROR payloads:
// spec/F1-wire.md §2, §4-§6, §8. Framing (`decode_frame`) is separate
// from role/payload validation (`validate_site_frame`): registry/peer
// frame sets share the framing but are not this lane's to define (F5).

use std::collections::BTreeMap;

use crate::diff::{decode_diff, Op};
use crate::error::{error_code, error_name, Error, Result};
use crate::tree::Node;
use crate::value::Value;
use crate::wire::{
    check_identifier, check_identifier_capped, encode_string, encode_varint, Reader,
    MAX_ERROR_BYTES, MAX_EVENT_INPUTS, MAX_FRAME_PAYLOAD, MAX_HANDLER_BYTES, MAX_HELLO_BYTES,
    MAX_PROP_KEY_BYTES,
};

pub const MAGIC: [u8; 2] = *b"HT";
pub const WIRE_VERSION: u8 = 1;

pub mod frame_type {
    pub const HELLO: u8 = 1;
    pub const RESOLVE: u8 = 2;
    pub const RESOLVED: u8 = 3;
    pub const GET: u8 = 4;
    pub const TREE: u8 = 5;
    pub const DIFF: u8 = 6;
    pub const EVENT: u8 = 7;
    pub const ERROR: u8 = 8;
    pub const PING: u8 = 9;
    pub const PONG: u8 = 10;
    pub const MANIFEST: u8 = 11;
    pub const ASSET: u8 = 12;
    pub const AUTH: u8 = 13;
    pub const CAP_REQUEST: u8 = 14;
    pub const CAP_GRANT: u8 = 15;
    pub const CLOSE: u8 = 16;
    pub const SNAPSHOT_REQ: u8 = 32;
    pub const SNAPSHOT: u8 = 33;
    pub const REGISTER: u8 = 34;
    pub const PEER_HELLO: u8 = 64;
    pub const HAVE: u8 = 65;
    pub const WANT: u8 = 66;
    pub const CHUNK: u8 = 67;
}

/// Allocated frame types (F1 §4). Payloads of allocated-but-unfrozen
/// types are opaque to F1 and owned by other lanes (F5/F6/later).
pub fn is_allocated_frame_type(t: u8) -> bool {
    matches!(t, 1..=16 | 32..=34 | 64..=67)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn encode(&self) -> Result<Vec<u8>> {
        encode_frame(self.frame_type, &self.payload)
    }
}

pub fn encode_frame(frame_type: u8, payload: &[u8]) -> Result<Vec<u8>> {
    if frame_type == 0 {
        return Err(Error::malformed(
            "frame type 0 is invalid and must never be sent",
        ));
    }
    if payload.len() > MAX_FRAME_PAYLOAD {
        return Err(Error::too_large(format!(
            "frame payload is {} bytes, cap is {MAX_FRAME_PAYLOAD}",
            payload.len()
        )));
    }
    let mut out = Vec::with_capacity(5 + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(WIRE_VERSION);
    out.push(frame_type);
    encode_varint(payload.len() as u64, &mut out);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decode one frame from the front of `buf`, returning the frame and
/// bytes consumed (for stream buffers holding several frames).
/// A declared length over 1 MiB is rejected from the header alone,
/// without requiring the payload to be present (F1 §7).
pub fn decode_frame(buf: &[u8]) -> Result<(Frame, usize)> {
    if buf.len() < 4 {
        return Err(Error::malformed("truncated frame header"));
    }
    if buf[0..2] != MAGIC {
        return Err(Error::malformed("bad magic — not HyperTok"));
    }
    if buf[2] != WIRE_VERSION {
        return Err(Error::VersionMismatch(buf[2]));
    }
    let frame_type = buf[3];
    if frame_type == 0 {
        return Err(Error::malformed("frame type 0 is invalid"));
    }
    let (len, varint_len) = crate::wire::decode_varint(&buf[4..])?;
    if len > MAX_FRAME_PAYLOAD as u64 {
        return Err(Error::too_large(format!(
            "frame payload declares {len} bytes, cap is {MAX_FRAME_PAYLOAD}"
        )));
    }
    let len = len as usize;
    let start = 4 + varint_len;
    if buf.len() - start < len {
        return Err(Error::malformed("truncated frame payload"));
    }
    Ok((
        Frame {
            frame_type,
            payload: buf[start..start + len].to_vec(),
        },
        start + len,
    ))
}

/// Decode a buffer holding exactly one frame; trailing bytes are
/// `malformed` (the stream is not resynchronisable, F1 §2).
pub fn decode_frame_exact(buf: &[u8]) -> Result<Frame> {
    let (frame, consumed) = decode_frame(buf)?;
    if consumed != buf.len() {
        return Err(Error::malformed(format!(
            "trailing bytes after frame ({} extra)",
            buf.len() - consumed
        )));
    }
    Ok(frame)
}

/// A frame validated for a site session (F1 §6), payload decoded.
#[derive(Debug, Clone, PartialEq)]
pub enum SiteFrame {
    /// `banner: true` = `"hypertok/1"` string payload (server form),
    /// `false` = empty payload (prototype client form). Both are golden.
    Hello {
        banner: bool,
    },
    Get,
    Tree(Node),
    Diff(Vec<Op>),
    Event(Event),
    Error(ErrorInfo),
    Ping,
    Pong,
    /// Unknown experimental type 128..=255: ignore, stay open, no reply.
    Ignored {
        frame_type: u8,
    },
}

/// Validate a frame against the site-session frame set and decode its
/// payload exactly. Allocated types belonging to other roles are
/// `unsupported_frame` (stay open); unallocated types 17..=127 are
/// `unsupported_frame` (close); experimental 128..=255 is ignored.
pub fn validate_site_frame(frame: &Frame) -> Result<SiteFrame> {
    use frame_type as ft;
    let payload = &frame.payload;
    match frame.frame_type {
        ft::HELLO => {
            if payload.is_empty() {
                return Ok(SiteFrame::Hello { banner: false });
            }
            let mut r = Reader::new(payload);
            let s = r.string_capped(MAX_HELLO_BYTES, "HELLO payload")?;
            r.finish("HELLO payload")?;
            if s == "hypertok/1" {
                Ok(SiteFrame::Hello { banner: true })
            } else {
                Err(Error::malformed(
                    "HELLO payload must be empty or \"hypertok/1\"",
                ))
            }
        }
        ft::GET => {
            expect_empty(payload, "GET")?;
            Ok(SiteFrame::Get)
        }
        ft::TREE => Ok(SiteFrame::Tree(Node::decode_exact(payload)?)),
        ft::DIFF => Ok(SiteFrame::Diff(decode_diff(payload)?)),
        ft::EVENT => Ok(SiteFrame::Event(decode_event(payload)?)),
        ft::ERROR => Ok(SiteFrame::Error(parse_error_payload(payload)?)),
        ft::PING => {
            expect_empty(payload, "PING")?;
            Ok(SiteFrame::Ping)
        }
        ft::PONG => {
            expect_empty(payload, "PONG")?;
            Ok(SiteFrame::Pong)
        }
        128..=255 => Ok(SiteFrame::Ignored {
            frame_type: frame.frame_type,
        }),
        t if is_allocated_frame_type(t) => Err(Error::UnsupportedFrame {
            frame_type: t,
            close: false,
        }),
        t => Err(Error::UnsupportedFrame {
            frame_type: t,
            close: true,
        }),
    }
}

fn expect_empty(payload: &[u8], what: &str) -> Result<()> {
    if payload.is_empty() {
        Ok(())
    } else {
        Err(Error::malformed(format!(
            "{what} payload must be empty in v1"
        )))
    }
}

/// HELLO payload: banner string (senders SHOULD) or empty (accepted).
pub fn hello_payload(banner: bool) -> Vec<u8> {
    if banner {
        let mut out = Vec::new();
        encode_string("hypertok/1", &mut out);
        out
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------- EVENT

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub handler: String,
    /// Sorted by key (canonical form, F1 §3.4).
    pub inputs: BTreeMap<String, Value>,
}

/// Decode an EVENT payload exactly (F1 §6.4). The empty handler is
/// never declared, so it is `handler_unknown` (semantic), not malformed.
pub fn decode_event(buf: &[u8]) -> Result<Event> {
    let mut r = Reader::new(buf);
    let handler = r.identifier(MAX_HANDLER_BYTES, "handler name")?;
    if handler.is_empty() {
        return Err(Error::HandlerUnknown("empty handler name".into()));
    }
    let count = r.count(MAX_EVENT_INPUTS, "EVENT inputs")?;
    let mut inputs = BTreeMap::new();
    let mut prev_key: Option<String> = None;
    for _ in 0..count {
        let key = r.identifier(MAX_PROP_KEY_BYTES, "EVENT input key")?;
        if let Some(prev) = &prev_key {
            if key.as_str() <= prev.as_str() {
                return Err(Error::malformed(
                    "EVENT input keys must be strictly ascending (unsorted or duplicate)",
                ));
            }
        }
        let value = Value::decode_from(&mut r, 0)?;
        prev_key = Some(key.clone());
        inputs.insert(key, value);
    }
    r.finish("EVENT payload")?;
    Ok(Event { handler, inputs })
}

pub fn encode_event(event: &Event) -> Result<Vec<u8>> {
    if event.handler.is_empty() {
        return Err(Error::HandlerUnknown("empty handler name".into()));
    }
    check_identifier_capped(&event.handler, MAX_HANDLER_BYTES, "handler name")?;
    if event.inputs.len() > MAX_EVENT_INPUTS {
        return Err(Error::too_large(format!(
            "EVENT input count {} over cap {MAX_EVENT_INPUTS}",
            event.inputs.len()
        )));
    }
    let mut out = Vec::new();
    encode_string(&event.handler, &mut out);
    encode_varint(event.inputs.len() as u64, &mut out);
    for (key, value) in &event.inputs {
        check_identifier_capped(key, MAX_PROP_KEY_BYTES, "EVENT input key")?;
        encode_string(key, &mut out);
        value.encode_into(&mut out, 0)?;
    }
    Ok(out)
}

// ---------------------------------------------------------------- ERROR

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorInfo {
    pub code: u8,
    /// Canonical name for `code` (F1 §5.1).
    pub name: &'static str,
    /// Diagnostic detail. Never render as trusted system UI (F1 §5.2).
    pub detail: String,
    /// The full payload string as received.
    pub raw: String,
}

/// Parse an ERROR payload: one canonical string, at most 1 KiB, of the
/// form `"<name>: <detail>"`. An unknown/missing prefix maps to
/// `internal` (15) with the whole string kept as diagnostics.
pub fn parse_error_payload(payload: &[u8]) -> Result<ErrorInfo> {
    let mut r = Reader::new(payload);
    let raw = r.string_capped(MAX_ERROR_BYTES, "ERROR message")?;
    r.finish("ERROR payload")?;
    if raw.chars().any(|c| (c as u32) < 0x20) {
        return Err(Error::malformed("ERROR message contains C0 controls"));
    }
    if let Some((name, detail)) = raw.split_once(": ") {
        if let Some(code) = error_code(name) {
            return Ok(ErrorInfo {
                code,
                name: error_name(code).unwrap_or("internal"),
                detail: detail.to_owned(),
                raw,
            });
        }
    }
    Ok(ErrorInfo {
        code: 15,
        name: "internal",
        detail: raw.clone(),
        raw,
    })
}

/// Build an ERROR payload with the mandatory `"<name>: "` prefix.
pub fn encode_error_payload(code: u8, detail: &str) -> Result<Vec<u8>> {
    let Some(name) = error_name(code) else {
        return Err(Error::malformed(format!(
            "error code {code} is not registered for sending"
        )));
    };
    if code == 0 {
        return Err(Error::malformed("error code 0 (ok) is never sent in ERROR"));
    }
    check_identifier(detail, "ERROR detail")
        .map_err(|_| Error::malformed("ERROR detail contains C0 controls"))?;
    let raw = format!("{name}: {detail}");
    if raw.len() > MAX_ERROR_BYTES {
        return Err(Error::too_large(format!(
            "ERROR message is {} bytes, cap is {MAX_ERROR_BYTES}",
            raw.len()
        )));
    }
    let mut out = Vec::new();
    encode_string(&raw, &mut out);
    Ok(out)
}

/// ERROR payload for one of this crate's errors. Detail is sanitised
/// (C0 controls replaced — an unknown diff op name is peer-controlled
/// text) and truncated to fit the 1 KiB cap, so this never fails.
pub fn error_payload_for(err: &Error) -> Vec<u8> {
    let detail: String = err
        .detail()
        .chars()
        .map(|c| if (c as u32) < 0x20 { '?' } else { c })
        .collect();
    let mut raw = format!("{}: {}", err.name(), detail);
    if raw.len() > MAX_ERROR_BYTES {
        let mut cut = MAX_ERROR_BYTES;
        while !raw.is_char_boundary(cut) {
            cut -= 1;
        }
        raw.truncate(cut);
    }
    let mut out = Vec::new();
    encode_string(&raw, &mut out);
    out
}
